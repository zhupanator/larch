#!/bin/bash
# Install the release-matched Rust executable when needed, then replace this
# process with it. Keep this bootstrap compatible with macOS Bash 3.2.
# It names the system's Bash: `env` is one more program, and may find a newer
# Bash on PATH, which starts and forks more slowly. This runs before every
# command and hook.
set -eEuo pipefail

readonly RELEASE_REPO="zhupanator/larch"
readonly RELEASE_WORKFLOW="zhupanator/larch/.github/workflows/rust-release-assets.yaml"
# The branch .claude-plugin/marketplace.json pins installed plugin content to.
# Shared with RELEASE_PIN_REF in crates/larch-cli/src/release_publish.rs and the
# descriptor's "ref" field; all three change together. Not "release": Git refs
# are paths, so refs/heads/release cannot coexist with the release/v<version>
# candidate branches /release Step 5 creates.
readonly RELEASE_PIN_REF="stable"
readonly LOCK_WAIT_SECONDS=120
readonly LARCH_NO_INSTALL_EXIT=97
readonly TAB=$'\t'
# An inherited option must not make two names equal that differ in case, or end
# this script where a pattern matches no file.
shopt -u nocasematch failglob

plugin_root=""
plugin_data=""
bin_dir=""
binary_path=""
stage_dir=""
stage_parent=""
lock_dir=""
lock_held=false
sha_command=""
# The answer of a function whose comment names it. Bash forks a process for
# each command substitution, and every command of an epic's run asks several.
said=""
# What `check_run_pins` reads and finds of an `implement-epic` command.
epic_run="" epic_loop="" epic_scratch="" epic_epic="" epic_continuation="" epic_limit="" epic_asap="" epic_key=""
held_dir="" held_loop="" held_how="" held_pin="" moved_pin="" kept_root=""
# What `load_move` reads of an epic's newest move.
move_stage="" move_ran="" move_loop="" move_root="" move_sha="" move_cancel=""
# Whether a verified local patched copy is the plugin root or has this script, so
# that nothing is installed.
patched=false

# The caller's variables that hold a credential, by the names that
# crates/larch-core/data/credential-names.mk lists. No program gets them but `gh`,
# two of them, larch, which withholds them from what it starts itself, and the
# system's `awk` and `env`, by which they are withheld here.
credentials=""

withhold_credentials() {
    local name="" names=""
    local odd=()
    # The system's awk tells the names alone, and also those that Bash has no
    # variable for, such as `APP-X_TOKEN`: `export -n` can't withhold those.
    names="$(PATH="/usr/bin:/bin:$PATH" LC_ALL=C awk 'BEGIN {
        for (name in ENVIRON) {
            if (name ~ /_(ACCESS_KEY|ACCESS_KEY_ID|API_KEY|API_KEY_FILE|AUTHTOKEN|CREDENTIALS|CREDENTIALS_FILE)$/ \
                || name ~ /_(PASSPHRASE|PASSWORD|PRIVATE_KEY|SECRET|SECRET_KEY|TOKEN|TOKEN_FILE)$/ \
                || name ~ /^(API_KEY|AUTHORIZATION|AWS_CONFIG_FILE|CLOUDSDK_CONFIG|LARCH_SLACK_WEBHOOK_URL)$/ \
                || name ~ /^(PASSWORD|PRIVATE_KEY|SECRET|TOKEN)$/)
                print (name ~ /\n/ ? "broken " : name ~ /^[A-Za-z_][A-Za-z0-9_]*$/ ? "" : "odd ") name
        }
    }')" || die "the names of the environment could not be read"
    # No here-string: Bash 3.2 goes on without it where it can write no file.
    local IFS=$'\n'
    set -f
    for name in $names; do
        case "$name" in
            "broken "*) die "an environment variable that looks like a credential has a line break in its name; unset it" ;;
            "odd "*) odd[${#odd[@]}]="-u"; odd[${#odd[@]}]="${name#odd }" ;;
            *)
                export -n "${name?}"
                credentials="$credentials $name"
                ;;
        esac
    done
    set +f
    IFS=$' \t\n'
    # No larch reads a variable of such a name: this script starts again without.
    if [ "${#odd[@]}" -gt 0 ]; then
        return_credentials
        exec /usr/bin/env "${odd[@]}" "$BASH" "${BASH_SOURCE[0]}" "$@"
    fi
}

return_credentials() {
    local name=""
    for name in $credentials; do
        export "${name?}"
    done
}

# `gh` may sign in by one of these.
signed_in_gh() (
    for name in $credentials; do
        case "$name" in GH_TOKEN|GITHUB_TOKEN) export "${name?}" ;; esac
    done
    exec gh "$@"
)

retry_hint() {
    printf '%s\n' "Retry the command after correcting the reported problem. No existing larch binary was changed before verified installation." >&2
}

die() {
    printf 'larch bootstrap: %s\n' "$1" >&2
    retry_hint
    exit 1
}

read_lock_owner() {
    local owner_path="$1"
    local owner=""
    [ -f "$owner_path" ] && [ ! -L "$owner_path" ] || return 1
    owner="$(awk 'NR == 1 && $0 ~ /^[1-9][0-9]*$/ { value = $0; next } { exit 1 } END { if (NR == 1) print value; else exit 1 }' "$owner_path")" || return 1
    printf '%s\n' "$owner"
}

cleanup() {
    local owner=""
    if [ "$lock_held" = true ] && [ -n "$lock_dir" ] && [ -d "$lock_dir" ] && [ ! -L "$lock_dir" ]; then
        owner="$(read_lock_owner "$lock_dir/owner" 2>/dev/null || true)"
        if [ "$owner" = "$$" ]; then
            rm -f -- "$lock_dir/owner"
            rmdir "$lock_dir" 2>/dev/null || true
        fi
    fi
    lock_held=false
    if [ -n "$stage_dir" ] && [ -n "$stage_parent" ]; then
        case "$stage_dir" in
            "$stage_parent"/.larch-bootstrap.*)
                if [ -d "$stage_dir" ] && [ ! -L "$stage_dir" ]; then
                    rm -rf -- "$stage_dir"
                fi
                ;;
        esac
    fi
    stage_dir=""
}

unexpected_error() {
    local status="$1"
    local line="$2"
    trap - ERR
    printf 'larch bootstrap: installation failed at script line %s (exit %s).\n' "$line" "$status" >&2
    retry_hint
    exit "$status"
}

trap cleanup EXIT
trap 'unexpected_error "$?" "$LINENO"' ERR

validate_absolute_path() {
    local label="$1"
    local path="$2"
    local probe=""
    case "$path" in
        /*) ;;
        *) die "$label must be an absolute path" ;;
    esac
    case "$path/" in
        *$'\n'*|*'/../'*|*'/./'*|*'//'*) die "$label contains an unsafe path component" ;;
    esac
    probe="$path"
    while [ "$probe" != "/" ]; do
        if [ -L "$probe" ]; then
            die "$label or one of its existing ancestors is a symlink: $probe"
        fi
        probe="${probe%/*}"
        [ -n "$probe" ] || probe="/"
    done
}

read_plugin_version() {
    local manifest="$1"
    local version=""
    local text=""
    local line=""
    local count=0
    # Split at newlines, then at quotes, and expand no file names. Every caller
    # runs this in a subshell, so the setting ends with it.
    local IFS=$'\n'
    set -f
    [ -f "$manifest" ] && [ ! -L "$manifest" ] || die "plugin manifest is missing or unsafe: $manifest"
    # Bash reads it itself: this runs before every command, and awk would be one
    # more program to start. It reads the file once, up to a NUL, which newer
    # versions of Bash would drop from a line.
    if IFS= read -r -d '' text < "$manifest"; then
        die "plugin manifest holds a NUL byte"
    fi
    for line in $text; do
        # In a line `"version": "1.2.3"`, the key is field 2 and the value field 4.
        IFS='"'
        # shellcheck disable=SC2086 # the split at quotes is the point
        set -- $line
        [ "${2-}" = version ] || continue
        count=$((count + 1))
        version="${4-}"
    done
    [ "$count" -eq 1 ] || die "plugin manifest must contain exactly one version string"
    if ! [[ "$version" =~ ^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$ ]]; then
        die "plugin manifest version is not a release semantic version"
    fi
    printf '%s\n' "$version"
}

validate_release_version() {
    local version="$1"
    if ! [[ "$version" =~ ^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$ ]]; then
        die "requested release version is not a semantic version"
    fi
}

resolve_target() {
    local platform=""
    platform="$(uname -sm)"
    case "$platform" in
        "Darwin arm64"|"Darwin aarch64") printf '%s\n' "aarch64-apple-darwin" ;;
        "Darwin x86_64"|"Darwin amd64") printf '%s\n' "x86_64-apple-darwin" ;;
        "Linux arm64"|"Linux aarch64") printf '%s\n' "aarch64-unknown-linux-gnu" ;;
        "Linux x86_64"|"Linux amd64") printf '%s\n' "x86_64-unknown-linux-gnu" ;;
        *) die "unsupported operating system or architecture: ${platform/ //}" ;;
    esac
}

require_release_install_target() {
    local target="$1"
    case "$target" in
        aarch64-apple-darwin) ;;
        *) die "unsupported operating system or architecture for release install: $target (larch releases ship only aarch64-apple-darwin)" ;;
    esac
}

binary_matches_version() {
    local candidate="$1"
    local expected_version="$2"
    local reported=""
    [ -f "$candidate" ] && [ ! -L "$candidate" ] && [ -x "$candidate" ] || return 1
    reported="$("$candidate" --version </dev/null 2>/dev/null)" || return 1
    [ "$reported" = "larch $expected_version" ]
}

binary_passes_self_check() {
    local candidate="$1"
    local expected_version="$2"
    local expected_target="$3"
    local reported=""
    local expected=""
    reported="$("$candidate" bootstrap self-check </dev/null 2>/dev/null)" || return 1
    expected="{\"schema_version\":1,\"version\":\"$expected_version\",\"target\":\"$expected_target\"}"
    [ "$reported" = "$expected" ]
}

# Ask for both at once; each must hold. The caller's input is the command's alone,
# and a job that outlives an interrupted launcher holds none of its outputs.
binary_is_verified() {
    local held=true
    [ -f "$1" ] && [ ! -L "$1" ] && [ -x "$1" ] || return 1
    { binary_matches_version "$1" "$2" || exit 1; } >/dev/null 2>&1 &
    binary_passes_self_check "$1" "$2" "$3" || held=false
    wait "$!" || held=false
    [ "$held" = true ]
}

find_sha_command() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha_command="sha256sum"
    elif [ -x /sbin/sha256sum ]; then
        # macOS's own, for a PATH without /sbin: shasum is a slower Perl script.
        sha_command="/sbin/sha256sum"
    elif command -v shasum >/dev/null 2>&1; then
        sha_command="shasum"
    else
        die "required SHA-256 tool is missing: install sha256sum or shasum"
    fi
}

require_commands() {
    local command_name=""
    for command_name in awk chmod cmp dd env gh gzip kill ln mkdir mktemp mv rm rmdir sed sleep sort tar tr uname wc; do
        command -v "$command_name" >/dev/null 2>&1 || die "required tool is missing: $command_name"
    done
    find_sha_command
    signed_in_gh release verify --help >/dev/null 2>&1 || die "GitHub CLI is too old: gh release verify is required"
    signed_in_gh attestation verify --help >/dev/null 2>&1 || die "GitHub CLI is too old: gh attestation verify is required"
    signed_in_gh release view --help 2>/dev/null | awk '/isImmutable/ { found = 1 } END { exit(found ? 0 : 1) }' || die "GitHub CLI is too old: immutable release metadata is required"
}

sha256_file() {
    local path="$1"
    local digest=""
    if [ "$sha_command" = shasum ]; then
        digest="$(shasum -a 256 "$path")"
    else
        digest="$("$sha_command" "$path")"
    fi
    digest="${digest%%[[:space:]]*}"
    case "$digest" in
        *[!0-9a-f]*|'') die "SHA-256 tool returned an invalid digest for ${path##*/}" ;;
    esac
    [ "${#digest}" -eq 64 ] || die "SHA-256 tool returned an invalid digest length for ${path##*/}"
    printf '%s\n' "$digest"
}

acquire_lock() {
    local attempts=0
    local observed_owner=""
    local moved_owner=""
    local stale_claim=""
    mkdir -p -- "$plugin_data"
    [ -d "$plugin_data" ] && [ ! -L "$plugin_data" ] || die "plugin data root is not a real directory"
    chmod 700 "$plugin_data"
    lock_dir="$plugin_data/bootstrap.lock"
    while ! mkdir "$lock_dir" 2>/dev/null; do
        [ -d "$lock_dir" ] && [ ! -L "$lock_dir" ] || die "bootstrap lock path is unsafe"
        observed_owner="$(read_lock_owner "$lock_dir/owner" 2>/dev/null || true)"
        if [ -n "$observed_owner" ] && ! kill -0 "$observed_owner" 2>/dev/null; then
            stale_claim="$plugin_data/.bootstrap-lock-stale.$$"
            [ ! -e "$stale_claim" ] && [ ! -L "$stale_claim" ] || die "stale-lock claim path already exists"
            if mv "$lock_dir" "$stale_claim" 2>/dev/null; then
                moved_owner="$(read_lock_owner "$stale_claim/owner" 2>/dev/null || true)"
                if [ "$moved_owner" != "$observed_owner" ]; then
                    [ -e "$lock_dir" ] || mv "$stale_claim" "$lock_dir"
                else
                    rm -f -- "$stale_claim/owner"
                    if ! rmdir "$stale_claim"; then
                        [ -e "$lock_dir" ] || mv "$stale_claim" "$lock_dir"
                        die "stale bootstrap lock contains unexpected files"
                    fi
                fi
            fi
        elif [ -z "$observed_owner" ] && [ "$attempts" -ge 2 ]; then
            rmdir "$lock_dir" 2>/dev/null || true
        fi
        attempts=$((attempts + 1))
        [ "$attempts" -lt "$LOCK_WAIT_SECONDS" ] || die "timed out waiting for another larch bootstrap; retry after it exits"
        sleep 1
    done
    lock_held=true
    umask 077
    printf '%s\n' "$$" > "$lock_dir/owner"
    [ "$(read_lock_owner "$lock_dir/owner")" = "$$" ] || die "bootstrap lock ownership could not be verified"
}

write_expected_release_assets() {
    local version="$1"
    local output="$2"
    printf '%s\n' \
        "larch-v$version-SHA256SUMS" \
        "larch-v$version-aarch64-apple-darwin.tar.gz" \
        "larch-v$version-manifest.json" | sort > "$output"
}

# Call from a function body, never inside a command substitution: `die` must run
# in the main shell so one clear message replaces the generic ERR-trap report.
require_commit_sha() {
    local label="$1"
    local sha="$2"
    case "$sha" in
        *[!0-9a-f]*|'') die "$label is invalid" ;;
    esac
    [ "${#sha}" -eq 40 ] || die "$label has an invalid length"
}

# Prove the plugin content a pinned install would fetch and the binary this
# release ships come from one commit, before any plugin state is mutated.
verify_release_pin() {
    local tag="$1"
    local tag_commit="$2"
    local pin_commit=""
    pin_commit="$(signed_in_gh api "repos/$RELEASE_REPO/git/ref/heads/$RELEASE_PIN_REF" --jq '.object.sha' 2>/dev/null || true)"
    [ -n "$pin_commit" ] || die "release pin branch refs/heads/$RELEASE_PIN_REF could not be read; the marketplace descriptor pins installed plugin content to it"
    require_commit_sha "release pin commit" "$pin_commit"
    if [ "$pin_commit" != "$tag_commit" ]; then
        die "plugin content and executable would come from different commits: refs/heads/$RELEASE_PIN_REF is at $pin_commit but $tag is at $tag_commit. Retry after the in-flight release finishes advancing the pin."
    fi
    printf 'LARCH_PREFLIGHT_PIN_VERIFIED=true\n'
}

verify_release_surface() {
    local version="$1"
    local tag="$2"
    local release_info="$stage_dir/release-info.txt"
    local actual_assets="$stage_dir/release-assets.txt"
    local expected_assets="$stage_dir/expected-assets.txt"
    signed_in_gh release verify "$tag" --repo "$RELEASE_REPO" >/dev/null
    signed_in_gh release view "$tag" --repo "$RELEASE_REPO" \
        --json tagName,isImmutable,isDraft,isPrerelease,assets \
        --jq '.tagName, (.isImmutable | tostring), (.isDraft | tostring), (.isPrerelease | tostring), (.assets[].name)' > "$release_info"
    [ "$(sed -n '1p' "$release_info")" = "$tag" ] || die "release tag identity mismatch"
    [ "$(sed -n '2p' "$release_info")" = "true" ] || die "release is not immutable"
    [ "$(sed -n '3p' "$release_info")" = "false" ] || die "release is still a draft"
    [ "$(sed -n '4p' "$release_info")" = "false" ] || die "release is a prerelease"
    sed -n '5,$p' "$release_info" | sort > "$actual_assets"
    write_expected_release_assets "$version" "$expected_assets"
    cmp -s "$actual_assets" "$expected_assets" || die "release asset allowlist mismatch"
}

validate_checksums() {
    local path="$1"
    local version="$2"
    local target="$3"
    awk -v version="$version" -v selected="$target" '
        function fail() { exit 1 }
        {
            if (NR > 2 || length($0) < 67) fail()
            digest = substr($0, 1, 64)
            separator = substr($0, 65, 2)
            name = substr($0, 67)
            if (digest !~ /^[0-9a-f]+$/ || length(digest) != 64 || separator != "  ") fail()
            if (NR == 1) {
                target = "aarch64-apple-darwin"
                expected = "larch-v" version "-" target ".tar.gz"
                if (name != expected) fail()
                if (target == selected) selected_digest = digest
            } else {
                if (name != "larch-v" version "-manifest.json") fail()
                manifest_digest = digest
            }
        }
        END {
            if (NR != 2 || selected_digest == "" || manifest_digest == "") exit 1
            print manifest_digest, selected_digest
        }
    ' "$path"
}

validate_manifest() {
    local path="$1"
    local version="$2"
    local tag="$3"
    local source_commit="$4"
    local selected_target="$5"
    awk -v version="$version" -v tag="$tag" -v commit="$source_commit" -v selected="$selected_target" '
        function fail() { exit 1 }
        function exact(expected) { if ($0 != expected) fail() }
        NR == 1 { exact("{"); next }
        NR == 2 { exact("  \"schema_version\": 1,"); next }
        NR == 3 { exact("  \"plugin_version\": \"" version "\","); next }
        NR == 4 { exact("  \"tag\": \"" tag "\","); next }
        NR == 5 { exact("  \"source_commit\": \"" commit "\","); next }
        NR == 6 { exact("  \"assets\": ["); next }
        NR >= 7 && NR <= 17 {
            position = NR - 6
            target = "aarch64-apple-darwin"
            if (position == 1) exact("    {")
            else if (position == 2) exact("      \"target\": \"" target "\",")
            else if (position == 3) exact("      \"archive\": \"larch-v" version "-" target ".tar.gz\",")
            else if (position == 4) {
                if ($0 !~ /^      "byte_size": [1-9][0-9]*,$/) fail()
                value = $0
                sub(/^      "byte_size": /, "", value)
                sub(/,$/, "", value)
                if (target == selected) selected_size = value
            }
            else if (position == 5) {
                if ($0 !~ /^      "sha256": "[0-9a-f]+",$/) fail()
                value = $0
                sub(/^      "sha256": "/, "", value)
                sub(/",$/, "", value)
                if (length(value) != 64) fail()
                if (target == selected) selected_digest = value
            }
            else if (position == 6) exact("      \"binary_path\": \"larch\",")
            else if (position == 7) exact("      \"minimum_os_or_libc\": {")
            else if (position == 8) exact("        \"kind\": \"macos\",")
            else if (position == 9) exact("        \"version\": \"11.0\"")
            else if (position == 10) exact("      }")
            else exact("    }")
            next
        }
        NR == 18 { exact("  ]"); next }
        NR == 19 { exact("}"); next }
        { fail() }
        END {
            if (NR != 19 || selected_size == "" || selected_digest == "") exit 1
            print selected_size, selected_digest
        }
    ' "$path"
}

header_text() {
    local tar_path="$1"
    local offset="$2"
    local length="$3"
    dd if="$tar_path" bs=1 skip="$offset" count="$length" 2>/dev/null | tr -d '\000'
}

header_octal_size() {
    local tar_path="$1"
    local header_offset="$2"
    local raw=""
    raw="$(dd if="$tar_path" bs=1 skip="$((header_offset + 124))" count=12 2>/dev/null | tr -d '\000 ')"
    case "$raw" in
        *[!0-7]*|'') die "archive contains an invalid tar size field" ;;
    esac
    printf '%s\n' "$((8#$raw))"
}

validate_tar_header() {
    local tar_path="$1"
    local header_offset="$2"
    local expected_name="$3"
    [ "$(header_text "$tar_path" "$header_offset" 100)" = "$expected_name" ] || die "archive member name allowlist mismatch"
    [ "$(header_text "$tar_path" "$((header_offset + 156))" 1)" = "0" ] || die "archive contains a symlink or special file"
    [ -z "$(header_text "$tar_path" "$((header_offset + 157))" 100)" ] || die "archive member has an unexpected link target"
    [ -z "$(header_text "$tar_path" "$((header_offset + 345))" 155)" ] || die "archive member has an unexpected path prefix"
}

validate_and_extract_archive() {
    local archive="$1"
    local output_binary="$2"
    local tar_path="$stage_dir/archive.tar"
    local members="$stage_dir/archive-members.txt"
    local expected_members="$stage_dir/expected-members.txt"
    local first_size=0
    local second_offset=0
    local second_size=0
    local trailer_offset=0
    local tar_size=0
    local nonzero_trailer=0
    gzip -dc "$archive" > "$tar_path"
    tar -tzf "$archive" > "$members"
    printf 'larch\nLICENSE\n' > "$expected_members"
    cmp -s "$members" "$expected_members" || die "archive member allowlist mismatch"
    validate_tar_header "$tar_path" 0 "larch"
    first_size="$(header_octal_size "$tar_path" 0)"
    [ "$first_size" -gt 0 ] || die "archive executable is empty"
    second_offset=$((512 + ((first_size + 511) / 512) * 512))
    validate_tar_header "$tar_path" "$second_offset" "LICENSE"
    second_size="$(header_octal_size "$tar_path" "$second_offset")"
    [ "$second_size" -gt 0 ] || die "archive license is empty"
    trailer_offset=$((second_offset + 512 + ((second_size + 511) / 512) * 512))
    tar_size="$(wc -c < "$tar_path" | tr -d '[:space:]')"
    [ "$tar_size" -ge $((trailer_offset + 1024)) ] || die "archive is missing the tar end marker"
    [ $((tar_size % 512)) -eq 0 ] || die "archive tar size is not block aligned"
    nonzero_trailer="$(dd if="$tar_path" bs=1 skip="$trailer_offset" 2>/dev/null | tr -d '\000' | wc -c | tr -d '[:space:]')"
    [ "$nonzero_trailer" -eq 0 ] || die "archive contains unexpected trailing data"
    umask 077
    tar -xOzf "$archive" larch > "$output_binary"
    chmod 755 "$output_binary"
    [ -f "$output_binary" ] && [ ! -L "$output_binary" ] && [ -x "$output_binary" ] || die "staged executable is not a regular executable file"
}

verify_download_set() {
    local download_dir="$1"
    local manifest_name="$2"
    local checksums_name="$3"
    local archive_name="$4"
    local entry=""
    local name=""
    local count=0
    for entry in "$download_dir"/* "$download_dir"/.[!.]* "$download_dir"/..?*; do
        if [ ! -e "$entry" ] && [ ! -L "$entry" ]; then
            continue
        fi
        count=$((count + 1))
        [ -f "$entry" ] && [ ! -L "$entry" ] || die "download staging contains a non-regular entry"
        name="${entry##*/}"
        case "$name" in
            "$manifest_name"|"$checksums_name"|"$archive_name") ;;
            *) die "download staging contains an unexpected asset: $name" ;;
        esac
    done
    [ "$count" -eq 3 ] || die "download staging does not contain exactly three requested assets"
}

# The archive that a preflight verified, for the installation that follows it. The
# installation trusts nothing here: it verifies the archive as a downloaded one.
# There is one at most, and a failure to keep it only means another download.
keep_preflighted() {
    local kept_dir="$plugin_data/preflighted"
    if ! { rm -rf -- "$kept_dir" && mkdir -m 700 "$kept_dir" && mv -- "$1" "$kept_dir/"; }; then
        printf 'larch bootstrap: the verified archive could not be kept for the installation\n' >&2
    fi
}

# Copy the kept archive to $1 in private staging, or fail when there is none. A copy
# is a file that nobody else has open or linked. No release is near 256 MiB.
take_preflighted() {
    local kept_dir="$plugin_data/preflighted"
    local kept="$kept_dir/${1##*/}"
    local size=""
    # `-L` first: the other tests look at the target of a link.
    [ ! -L "$kept_dir" ] && [ -d "$kept_dir" ] || return 1
    [ ! -L "$kept" ] && [ -f "$kept" ] || return 1
    size="$(wc -c < "$kept" | tr -d '[:space:]')" || return 1
    if [ "$size" -le 268435456 ] && cp -- "$kept" "$1" && [ -f "$1" ] && [ ! -L "$1" ]; then
        rm -rf -- "$kept_dir" || true
        return 0
    fi
    rm -rf -- "$1"
    return 1
}

install_release_binary() {
    local version="$1"
    local target="$2"
    local publish_binary="${3:-true}"
    local verify_pin="${4:-false}"
    local tag="v$version"
    local source_commit=""
    local download_dir=""
    local manifest_name="larch-v$version-manifest.json"
    local checksums_name="larch-v$version-SHA256SUMS"
    local archive_name="larch-v$version-$target.tar.gz"
    local manifest_path=""
    local checksums_path=""
    local archive_path=""
    local checksum_record=""
    local manifest_record=""
    local manifest_checksum=""
    local archive_checksum=""
    local archive_size=""
    local archive_manifest_digest=""
    local actual_size=""
    local actual_digest=""
    local staged_binary=""
    local previous_binary=""

    require_release_install_target "$target"
    verify_release_surface "$version" "$tag"
    source_commit="$(signed_in_gh api "repos/$RELEASE_REPO/commits/$tag" --jq '.sha')"
    require_commit_sha "release source commit" "$source_commit"
    if [ "$verify_pin" = true ]; then
        verify_release_pin "$tag" "$source_commit"
    fi

    download_dir="$stage_dir/download"
    mkdir "$download_dir"
    manifest_path="$download_dir/$manifest_name"
    checksums_path="$download_dir/$checksums_name"
    archive_path="$download_dir/$archive_name"
    if [ "$publish_binary" = true ] && take_preflighted "$archive_path"; then
        signed_in_gh release download "$tag" --repo "$RELEASE_REPO" --dir "$download_dir" \
            --pattern "$manifest_name" --pattern "$checksums_name"
        # Its record in the checksum file is checked below, as for a download.
        if ! awk -v name="$archive_name" -v digest="$(sha256_file "$archive_path")" \
            '$1 == digest && $2 == name { found = 1 } END { exit !found }' "$checksums_path"; then
            rm -f -- "$archive_path"
            signed_in_gh release download "$tag" --repo "$RELEASE_REPO" --dir "$download_dir" --pattern "$archive_name"
        fi
    else
        signed_in_gh release download "$tag" --repo "$RELEASE_REPO" --dir "$download_dir" \
            --pattern "$manifest_name" --pattern "$checksums_name" --pattern "$archive_name"
    fi
    verify_download_set "$download_dir" "$manifest_name" "$checksums_name" "$archive_name"

    signed_in_gh attestation verify "$manifest_path" --repo "$RELEASE_REPO" --signer-workflow "$RELEASE_WORKFLOW" \
        --source-ref "refs/tags/$tag" --source-digest "$source_commit" --deny-self-hosted-runners >/dev/null
    signed_in_gh attestation verify "$checksums_path" --repo "$RELEASE_REPO" --signer-workflow "$RELEASE_WORKFLOW" \
        --source-ref "refs/tags/$tag" --source-digest "$source_commit" --deny-self-hosted-runners >/dev/null
    signed_in_gh attestation verify "$archive_path" --repo "$RELEASE_REPO" --signer-workflow "$RELEASE_WORKFLOW" \
        --source-ref "refs/tags/$tag" --source-digest "$source_commit" --deny-self-hosted-runners >/dev/null

    if ! checksum_record="$(validate_checksums "$checksums_path" "$version" "$target")"; then
        die "checksum file violates the release schema"
    fi
    case "$checksum_record" in
        *' '*) ;;
        *) die "checksum parser returned malformed data" ;;
    esac
    manifest_checksum="${checksum_record%% *}"
    archive_checksum="${checksum_record#* }"
    case "$archive_checksum" in
        *' '*) die "checksum parser returned malformed data" ;;
    esac
    [ "$(sha256_file "$manifest_path")" = "$manifest_checksum" ] || die "manifest SHA-256 digest mismatch"

    if ! manifest_record="$(validate_manifest "$manifest_path" "$version" "$tag" "$source_commit" "$target")"; then
        die "manifest violates the strict schema or release identity"
    fi
    case "$manifest_record" in
        *' '*) ;;
        *) die "manifest parser returned malformed data" ;;
    esac
    archive_size="${manifest_record%% *}"
    archive_manifest_digest="${manifest_record#* }"
    case "$archive_manifest_digest" in
        *' '*) die "manifest parser returned malformed data" ;;
    esac
    [ "$archive_manifest_digest" = "$archive_checksum" ] || die "archive digest differs between manifest and checksum file"
    actual_size="$(wc -c < "$archive_path" | tr -d '[:space:]')"
    [ "$actual_size" = "$archive_size" ] || die "archive byte size does not match the manifest"
    actual_digest="$(sha256_file "$archive_path")"
    [ "$actual_digest" = "$archive_manifest_digest" ] || die "archive SHA-256 digest mismatch"

    staged_binary="$stage_dir/larch.staged"
    validate_and_extract_archive "$archive_path" "$staged_binary"
    binary_matches_version "$staged_binary" "$version" || die "staged executable reports the wrong version"
    binary_passes_self_check "$staged_binary" "$version" "$target" || die "staged executable failed its machine-readable self-check"

    if [ "$publish_binary" = false ]; then
        return 0
    fi

    if [ -e "$binary_path" ] || [ -L "$binary_path" ]; then
        [ -f "$binary_path" ] && [ ! -L "$binary_path" ] || die "existing larch binary is not a regular file"
        previous_binary="$stage_dir/larch.previous"
        ln "$binary_path" "$previous_binary"
    fi
    mv -f "$staged_binary" "$binary_path"
    if ! binary_matches_version "$binary_path" "$version" || ! binary_passes_self_check "$binary_path" "$version" "$target"; then
        if [ -n "$previous_binary" ] && [ -f "$previous_binary" ]; then
            mv -f "$previous_binary" "$binary_path"
        fi
        die "installed executable failed post-install verification"
    fi
}

# Verify the release $1 as an install does, and publish nothing. With $2
# false it may be an earlier release than the pinned one.
preflight_release() {
    local version="$1"
    local verify_pin="$2"
    local target=""

    validate_release_version "$version"
    plugin_data="${CLAUDE_PLUGIN_DATA:-}"
    [ -n "$plugin_data" ] || die "CLAUDE_PLUGIN_DATA is required for release preflight staging"
    while [ "$plugin_data" != "/" ] && [ "${plugin_data%/}" != "$plugin_data" ]; do
        plugin_data="${plugin_data%/}"
    done
    validate_absolute_path "CLAUDE_PLUGIN_DATA" "$plugin_data"
    require_commands
    acquire_lock
    target="$(resolve_target)"
    stage_parent="$plugin_data"
    stage_dir="$(mktemp -d "$stage_parent/.larch-bootstrap.XXXXXX")"
    case "$stage_dir" in
        "$stage_parent"/.larch-bootstrap.*) ;;
        *) die "mktemp returned a preflight path outside plugin data" ;;
    esac
    [ -d "$stage_dir" ] && [ ! -L "$stage_dir" ] || die "release preflight staging path is unsafe"
    install_release_binary "$version" "$target" false "$verify_pin"
    if [ "$verify_pin" = true ]; then
        keep_preflighted "$stage_dir/download/larch-v$version-$target.tar.gz"
    fi
    printf 'LARCH_PREFLIGHT_VERSION=%s\n' "$version"
    if [ "$verify_pin" = false ]; then
        printf 'LARCH_RELEASE_EXECUTABLE=%s\n' "$(sha256_file "$stage_dir/larch.staged")"
    fi
}

latest_stable_version() {
    local version=""
    command -v gh >/dev/null 2>&1 || die "required tool is missing: gh"
    signed_in_gh api --help >/dev/null 2>&1 || die "GitHub CLI is too old: gh api is required"
    # This repository exceeds GitHub's 1,000-result pagination ceiling. The
    # dedicated endpoint is bounded and excludes drafts and prereleases.
    version="$(
        signed_in_gh api "repos/$RELEASE_REPO/releases/latest" --jq '.tag_name' |
            awk '{ sub(/^v/, ""); if (found == "" && $0 ~ /^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$/) found = $0 } END { if (found != "") print found }'
    )"
    [ -n "$version" ] || die "GitHub returned no valid stable larch release tags"
    validate_release_version "$version"
    printf 'LARCH_STABLE_VERSION=%s\n' "$version"
}

run_binary() {
    local candidate="$1"
    shift
    cleanup
    trap - EXIT ERR
    if [ "${1:-}" = implement-epic ] && [ "${2:-}" = loop-end ] && [ -f "$epic_loop/sessions.tsv" ] \
        && [ "$(real_directory "$CLAUDE_PLUGIN_ROOT")" != "$(resolve_plugin_root_from_script)" ]; then
        run_loop_end "$candidate" "$@"
    fi
    return_credentials
    exec "$candidate" "$@"
    die "verified larch executable could not be started"
}

# Run `loop-end` of another installation than this script's, whose larch may
# not keep its `resume` line in the loop's `resume` file, and keep it there.
# Its output and its exit code pass through unchanged.
run_loop_end() {
    local output="" status=0 kept="" file="$epic_loop/resume"
    # The last stop's command is no longer the loop's once this one is judged.
    if last_verdict "$epic_loop" && [ "$said" = - ]; then
        rm -f -- "$file" 2>/dev/null || true
    fi
    if output="$(return_credentials; if "$@"; then status=0; else status=$?; fi; printf x; exit "$status")"; then
        status=0
    else
        status=$?
    fi
    printf '%s' "${output%x}" || true
    [ "$status" -eq 0 ] || exit "$status"
    kept="$(printf '%s' "${output%x}" | awk -F '\t' '$1 == "resume" && !found++ { print $2 }')" || kept=""
    # No command is left to a limit that is exhausted or unknown: that
    # `loop-end` kept the epic and its continuation itself.
    if [ -z "$kept" ] && printf '%s' "${output%x}" | awk -F '\t' '$1 == "exhausted" || $1 == "unknown" { found = 1 } END { exit !found }'; then
        exit 0
    fi
    if [ -d "$file" ] || ! { printf '%s' "${kept:+$kept
}" > "$file.$$" && mv -f -- "$file.$$" "$file"; } 2>/dev/null; then
        rm -f -- "$file.$$" "$file" 2>/dev/null || true
        printf 'larch bootstrap: %s cannot be written: keep the resume line above\n' "$file" >&2
    fi
    exit 0
}

# These read the small files of a run in Bash itself. A command of a run reads
# dozens of them, and each program started for one costs more than the reading.
# A file that Bash may read otherwise than `awk` and `head` is left to those: one
# that is no plain file, can't be read, or has a NUL byte.
is_plain_text() {
    [ -f "$1" ] && [ -r "$1" ] && ! IFS= read -r -d '' _ < "$1"
}

# The same for the first 1024 characters of the file $1, each of 4 bytes at
# most. A pin lists every installed file, and what is asked of it comes first.
starts_as_plain_text() {
    local start=""
    [ -f "$1" ] && [ -r "$1" ] || return 1
    # It ends at a NUL, at the 4096th or, with a status of 1, at the last one.
    ! IFS= read -r -d '' -n 4096 start < "$1" || [ "${#start}" -eq 4096 ]
}

# The value of the first `key<TAB>value` line of a file, in `said`; empty
# without one.
tab_value() {
    local line="" seen=0
    said=""
    [ -e "$1" ] || return 0
    if starts_as_plain_text "$1"; then
        while IFS= read -r line || [ -n "$line" ]; do
            seen=$((seen + ${#line} + 1))
            [ "$seen" -le 1024 ] || break
            case "$line" in
                "$2$TAB"*)
                    line="${line#*"$TAB"}"
                    said="${line%%"$TAB"*}"
                    return 0
                    ;;
                "$2") return 0 ;;
            esac
        done < "$1"
        [ "$seen" -gt 1024 ] || return 0
    fi
    said="$(awk -F '\t' -v key="$2" '$1 == key { print $2; exit }' "$1" 2>/dev/null)" || true
}

# The first line of a file, in `said`; empty without one.
first_line() {
    local line=""
    said=""
    [ -e "$1" ] || return 0
    if starts_as_plain_text "$1"; then
        IFS= read -r line < "$1" || true
        if [ "${#line}" -lt 1024 ]; then
            said="$line"
            return 0
        fi
    fi
    said="$(head -n 1 "$1" 2>/dev/null)" || true
}

# The verdict of the last session in the ledger of the loop directory $1: the
# sixth cell of its last line, in `said`.
last_verdict() {
    local line="" last=""
    said=""
    [ -e "$1/sessions.tsv" ] || return 0
    if ! is_plain_text "$1/sessions.tsv"; then
        said="$(awk -F '\t' 'END { print $6 }' "$1/sessions.tsv" 2>/dev/null)" || true
        return 0
    fi
    while IFS= read -r line || [ -n "$line" ]; do
        last="$line"
    done < "$1/sessions.tsv"
    for _ in 1 2 3 4 5; do
        case "$last" in *"$TAB"*) last="${last#*"$TAB"}" ;; *) last="" ;; esac
    done
    said="${last%%"$TAB"*}"
}

# What `dirname` prints for the path $1, in `said`, without line ends after it.
parent_of() {
    local path="$1"
    while [ "${path%/}" != "$path" ]; do path="${path%/}"; done
    case "$path" in
        */*) path="${path%/*}" ;;
        '') [ -n "$1" ] || path=. ;;
        *) path=. ;;
    esac
    while [ "${path%/}" != "$path" ]; do path="${path%/}"; done
    said="${path:-/}"
    while [ "${said%$'\n'}" != "$said" ]; do said="${said%$'\n'}"; done
}

# $1 in lower case, its ASCII letters alone, for Bash 3.2, in `said`.
lower() {
    local text="$1" letter=""
    for letter in Aa Bb Cc Dd Ee Ff Gg Hh Ii Jj Kk Ll Mm Nn Oo Pp Qq Rr Ss Tt Uu Vv Ww Xx Yy Zz; do
        while :; do
            case "$text" in *"${letter%?}"*) ;; *) break ;; esac
            text="${text%%"${letter%?}"*}${letter#?}${text#*"${letter%?}"}"
        done
    done
    said="$text"
}

# The real path of a directory; empty when it cannot be entered.
real_directory() {
    (CDPATH='' cd -- "$1" 2>/dev/null && pwd -P) || true
}

# What the command `loop-end` kept in the loop $1's `resume` file names after
# the epic: its $2, `continuation` or `limit`. Empty when it names none.
# Whether it ends with ` --asap`, `is_urgent` tells.
resumed() {
    local rest="" limit=""
    first_line "$1/resume"
    rest="$said"
    case "$rest" in
        "/implement-epic "*" "*) rest="${rest#/implement-epic }"; rest=" ${rest#* }" ;;
        *) return 0 ;;
    esac
    rest="${rest% --asap}"
    case "$rest" in *" --limit "*) limit="${rest##* --limit }"; rest="${rest% --limit *}" ;; esac
    if [ "$2" = limit ]; then
        printf '%s\n' "$limit"
    else
        printf '%s\n' "${rest# }"
    fi
}

# Whether the loop in $1 was started with `--asap`: its `asap` file holds its id.
is_urgent() {
    local id=""
    first_line "$1/asap"
    id="$said"
    [ -n "$id" ] && first_line "$1/loop" && [ "$id" = "$said" ]
}

# How the epic argument $1 names the epic $2, whose loop directory is $3:
# `sure` for a full GitHub reference, which is github.com's, or a URL, when
# the host in the directory's name is its host too; `unsure` for a number or a
# `<group>&<n>`, whose project or host larch alone resolves; nothing when it
# names another. An empty $3 leaves the host out.
epic_match() {
    local epic="" named="" number="" host="" sign="" blank=$' \t\v\f\r\n'
    lower "$1"
    epic="$said"
    epic="${epic#"${epic%%[!"$blank"]*}"}"
    epic="${epic%"${epic##*[!"$blank"]}"}"
    lower "$2"
    named="$said"
    [ -n "$named" ] || return 0
    case "$epic" in
        https://*/*)
            epic="${epic#https://}"
            epic="${epic%%[?#]*}"
            while [ "${epic%/}" != "$epic" ]; do epic="${epic%/}"; done
            host="${epic%%/*}"
            host="${host%:443}"
            epic="${epic#*/}"
            case "$epic" in
                groups/*/-/epics/*|groups/*/-/work_items/*)
                    epic="${epic#groups/}"
                    epic="${epic%%/-/*}&${epic##*/}"
                    ;;
                */issues/*) epic="${epic%/issues/*}#${epic##*/}" ;;
                *) return 0 ;;
            esac
            ;;
        ?*"#"*) host="github.com" ;;
    esac
    # A number that begins with zeros is the one without them.
    number="${epic##*[!0123456789]}"
    case "${epic%"$number"}" in
        ''|*[#\&])
            epic="${epic%"$number"}"
            while [ "${number#0?}" != "$number" ]; do number="${number#0}"; done
            epic="$epic$number"
            ;;
    esac
    if [ -n "$host" ]; then
        [ "$epic" = "$named" ] || return 0
        case "$3" in
            ''|*/"loop-${host/:/_3a}_2f"*) printf 'sure\n' ;;
        esac
        return 0
    fi
    number="${named##*[!0123456789]}"
    sign="${named%"$number"}"
    sign="${sign##*[!#&]}"
    case "$epic" in "$named"|"$number"|"$sign$number") printf 'unsure\n' ;; esac
}

# The loop directories under a scratch directory that a `loop-start` of the
# epic goes on with, one `<how it is matched> <directory> <file>` line each: a
# loop whose last session ended `done`, or that never had one, starts afresh
# on any installation. So does one that ended at its limit, unless the
# command `loop-end` kept names a continuation the epic does not hold: that is
# the `<file>`, else `-`.
loops_going_on() {
    local dir="" entry="" how="" file=""
    for dir in "$1"/implement-epic/loop-*; do
        [ -f "$dir/epic" ] || continue
        first_line "$dir/epic"
        how="$(epic_match "$2" "$said" "$dir")"
        [ -n "$how" ] || continue
        file=-
        if [ -s "$dir/sessions.tsv" ]; then
            last_verdict "$dir"
            case "$said" in
                done) continue ;;
                limit)
                    file="$(resumed "$dir" continuation)"
                    [ -n "$file" ] || continue
                    ;;
            esac
            printf '%s\t%s\t%s\n' "$how" "$dir" "$file"
            continue
        fi
        for entry in "$dir"/session-*; do
            [ -e "$entry" ] || continue
            printf '%s\t%s\t%s\n' "$how" "$dir" "$file"
            break
        done
    done
}

# The run directory under a scratch directory that holds a continuation file.
run_of_continuation() {
    local base="" held=""
    base="$(real_directory "$1/implement-epic")"
    parent_of "$2"
    held="$(real_directory "$said")"
    [ -n "$base" ] || return 0
    case "$held" in
        "$base"/*) held="${held#"$base"/}"; printf '%s\n' "$base/${held%%/*}" ;;
    esac
}

# The run directory that holds the continuation file $1 of the requested epic:
# under this command's scratch directory, or under one whose loop a move of the
# epic names.
owner_of_continuation() {
    local record="" match="" loop="" run=""
    run="$(run_of_continuation "$epic_scratch" "$1")"
    while [ -z "$run" ] && IFS="$TAB" read -r record match; do
        [ -f "$record" ] && [ -n "$(epic_match "$epic_epic" "$match" "$record")" ] || continue
        while [ -z "$run" ] && IFS= read -r loop; do
            [ -z "$loop" ] || run="$(run_of_continuation "${loop%/*/*}" "$1")"
        done <<EOF_MOVED
$(awk -F '\t' '$1 == "move" { print $2 }' "$record")
EOF_MOVED
    done <<EOF_RECORDS
$(move_records)
EOF_RECORDS
    [ -z "$run" ] || printf '%s\n' "$run"
}

# The pins that hold a verb of the run $1, or of the loop $2 alone, one
# `<directory> <key> <loop> <how>` line each, $3 being how the epic is matched,
# `sure` or `unsure`. The loop's own counts, by its
# directory, with the run's copy when that differs. Once the loop has begun a
# later run, the copy alone holds the earlier one, by the loop's id then, when
# the ledger has its session.
pins_of() {
    local run="$1"
    local loop="$2"
    local how="$3"
    local of_run="" now="" real=""
    if [ -n "$run" ]; then
        tab_value "$run/run.tsv" loop
        loop="$said"
        tab_value "$run/run.tsv" loop_id
        of_run="$said"
        [ -e "$run/installation.tsv" ] || run=""
    fi
    [ -z "$loop" ] || real="$(real_directory "$loop")"
    first_line "$loop/loop"
    now="$said"
    if [ -n "$run" ] && [ -n "$now" ] && [ -n "$of_run" ] && [ "$now" != "$of_run" ] \
        && tab_value "$run/run.tsv" id \
        && awk -F '\t' -v id="$said" -v of="$of_run" \
            '$2 == id && $3 == of { found = 1 } END { exit !found }' "$loop/sessions.tsv" 2>/dev/null; then
        printf '%s\t%s\t%s\t%s\n' "$run" "$of_run" "${real:--}" "$how"
        return 0
    fi
    if [ -n "$real" ] && [ -e "$loop/installation.tsv" ]; then
        printf '%s\t%s\t%s\t%s\n' "$loop" "$real" "$real" "$how"
        if [ -z "$run" ] || cmp -s "$run/installation.tsv" "$loop/installation.tsv"; then
            return 0
        fi
    fi
    # No record vouches for this copy, so it runs no other installation.
    [ -z "$run" ] || printf '%s\t-\t%s\t%s\n' "$run" "${real:--}" "$how"
}

# The pins of the run that holds the continuation file $1, as `pins_of` prints
# them, with how the requested epic is matched. A run of another epic has
# none: larch refuses it. A run that keeps a pin, whose `run.tsv` or loop is
# not of its epic, is held by its own copy alone, with the key `!`.
pins_of_continuation() {
    local run="" epic="" loop="" how=""
    run="$(owner_of_continuation "$1")"
    first_line "$run/epic"
    epic="$said"
    [ -n "$run" ] && [ -n "$epic" ] || return 0
    how="$(epic_match "$epic_epic" "$epic" "")"
    [ -n "$how" ] || return 0
    tab_value "$run/run.tsv" loop
    loop="$said"
    if [ -n "$loop" ] && tab_value "$run/run.tsv" epic && [ "$said" = "$epic" ] \
        && first_line "$loop/epic" && [ "$said" = "$epic" ] \
        && [ -n "$(epic_match "$epic_epic" "$epic" "$loop")" ]; then
        pins_of "$run" "" "$how"
    elif [ -e "$run/installation.tsv" ]; then
        printf '%s\t!\t%s\t%s\n' "$run" "${loop:--}" "$how"
    fi
}

# The pins a `loop-start` in the loop $1 is held to, its epic matched as $2.
# While a move waits for its first session that is the pin it goes to, with the
# key `moved`. An epic argument that does not say whose epic it is chooses no
# installation: another one than the target is held to the loop's own.
pins_of_loop() {
    local real="" record=""
    real="$(real_directory "$1")"
    state_directory
    record="$said/implement-epic/moves/${1##*/}"
    move_stage=""
    [ ! -e "$record" ] || load_move "$record" "" "" ""
    if [ "$move_stage" = prepared ] && [ "$move_loop" = "$real" ] \
        && { [ "$2" = sure ] || [ "$move_root" = "$(real_directory "$plugin_root")" ]; }; then
        printf '%s\tmoved\t%s\t%s\n' "$real" "$real" "$2"
        return 0
    fi
    pins_of "" "$1" "$2"
}

# The options of an `implement-epic` command this script reads, each into the
# variable `epic_<option>`.
read_epic_options() {
    local flag="" value=""
    while [ "$#" -gt 0 ]; do
        flag="$1"
        value="${2:-}"
        case "$flag" in --*=*) value="${flag#*=}"; flag="${flag%%=*}" ;; esac
        case "$flag" in
            --run) epic_run="$value" ;;
            --loop) epic_loop="$value" ;;
            --dir|--step-dir)
                # A step directory is `<run>/steps/<step>`.
                value="${value%/}"
                value="${value%/*}"
                epic_run="${value%/*}"
                ;;
            --scratch) epic_scratch="$value" ;;
            --epic) epic_epic="$value" ;;
            --continuation) epic_continuation="$value" ;;
            --limit) epic_limit="$value" ;;
            --asap) epic_asap=" --asap" ;;
            --key) epic_key="$value" ;;
        esac
        shift
    done
}

# The pins an `implement-epic` command is held to, as `pins_of` prints them.
pins_of_command() {
    local verb="$1"
    local loops="" line="" how="" loop="" file=""
    if [ "$verb" != loop-start ]; then
        [ -z "$epic_run$epic_loop" ] || pins_of "$epic_run" "$epic_loop" sure
        return 0
    fi
    [ -n "$epic_scratch" ] && [ -n "$epic_epic" ] || return 0
    loops="$(loops_going_on "$epic_scratch" "$epic_epic")"
    # No here-document: Bash 3.2 goes on without it where it can write no file.
    while [ -n "$loops" ]; do
        line="${loops%%$'\n'*}"
        loops="${loops#"$line"}"
        loops="${loops#$'\n'}"
        # Three cells, as `read` would take them: a line may have fewer, and tabs
        # before or after a cell are none of it.
        while [ "${line#"$TAB"}" != "$line" ]; do line="${line#"$TAB"}"; done
        how="${line%%"$TAB"*}"
        line="${line#"$how"}"
        while [ "${line#"$TAB"}" != "$line" ]; do line="${line#"$TAB"}"; done
        loop="${line%%"$TAB"*}"
        file="${line#"$loop"}"
        while [ "${file#"$TAB"}" != "$file" ]; do file="${file#"$TAB"}"; done
        while [ "${file%"$TAB"}" != "$file" ]; do file="${file%"$TAB"}"; done
        if [ "$file" = - ]; then
            pins_of_loop "$loop" "$how"
        elif [ -n "$file" ] && [ -z "$epic_continuation" ]; then
            pins_of_continuation "$file"
        fi
    done
    [ -z "$epic_continuation" ] || pins_of_continuation "$epic_continuation"
}

# Whether the plugin at $1 can restore approvals: its script and its
# executable are there and may run.
can_restore() {
    local file=""
    for file in scripts/larch.sh bin/larch; do
        [ -f "$1/$file" ] && [ ! -L "$1/$file" ] && [ -x "$1/$file" ] || return 1
    done
    [ -d "$1/skills/implement-epic/references/v2" ] \
        && (read_plugin_version "$1/.claude-plugin/plugin.json") >/dev/null 2>&1
}

# An installed larch that can restore approvals: this plugin unless its
# executable $1 is the one refused, else this script's own, else another in
# the same plugin cache, never the one at $3 that the refused run needs.
restoring_root() {
    local candidate="$1"
    local rejected="$2"
    local dir="" found=""
    # The last one that can is taken.
    for dir in "${plugin_root%/*}"/* "$(resolve_plugin_root_from_script)" "$plugin_root"; do
        [ "$dir" = "$plugin_root" ] || [ "$(real_directory "$dir")" != "$3" ] || continue
        if [ "$rejected" = true ] && [ "$candidate" -ef "$dir/bin/larch" ]; then
            continue
        fi
        ! can_restore "$dir" || found="$dir"
    done
    [ -z "$found" ] || printf '%s\n' "$found"
}

# The epics of the loops that the epic argument of a `loop-start` matched, or
# $1 when none is read.
epics_matched() {
    local how="" loop="" file="" epic="" all=""
    while IFS="$TAB" read -r how loop file; do
        # One that ended at its limit has a continuation in place of `-`.
        [ "$file" = - ] || { [ -n "$file" ] && [ -z "$epic_continuation" ]; } || continue
        first_line "$loop/epic"
        epic="$said"
        case ", $all, " in *", $epic, "*) continue ;; esac
        all="${all:+$all, }$epic"
    done <<EOF_MATCHED
$(loops_going_on "$epic_scratch" "$epic_epic")
EOF_MATCHED
    printf '%s\n' "${all:-$1}"
}

# Refuse a command whose pin in the directory $1, of the loop $2, the
# executable $3 does not meet; $5 is whether that executable is itself wrong.
# The commands it gives name their installation, whatever the environment.
refuse_pinned() {
    local dir="$1"
    local loop="$2"
    local candidate="$3"
    local why="$4"
    local rejected="${5:-true}"
    local pin="${moved_pin:-$dir/installation.tsv}"
    local root="" epic="" start="" resume="" restore="" session="" version="" asked="" matched="" file="$epic_continuation" limit="$epic_limit" asap="$epic_asap"
    tab_value "$pin" root
    root="$said"
    first_line "$dir/epic"
    epic="$said"
    epic="${epic:-<epic>}"
    restore="$(restoring_root "$candidate" "$rejected" "$root")"
    root="${root:-<its directory>}"
    if [ -n "$restore" ]; then
        restore="run \`CLAUDE_PLUGIN_ROOT=\"$restore\" env -u LARCH_BINARY \"$restore/scripts/larch.sh\" implement-epic approvals restore\`, which works with any installed larch"
    else
        restore="run \`implement-epic approvals restore\` with any larch that works, before anything else of the run"
    fi
    last_verdict "$loop"
    session="$said"
    if [ "$session" != - ]; then
        file="${file:-$(resumed "$loop" continuation)}"
        limit="${limit:-$(resumed "$loop" limit)}"
    fi
    if is_urgent "$loop"; then asap=" --asap"; fi
    start="/implement-epic $epic${file:+ $file}${limit:+ --limit $limit}$asap"
    resume="resume with \`claude --plugin-dir $root\`"
    if [ "$session" = - ]; then
        session="$(awk -F '\t' 'END { print $1 }' "$loop/sessions.tsv")"
        resume="$resume: session $session is not concluded, so once its agent has ended run \`CLAUDE_PLUGIN_ROOT=\"$root\" env -u LARCH_BINARY \"$root/scripts/larch.sh\" implement-epic loop-end --loop \"$loop\"\` first and settle what it asks, then the command of its \`resume\` line; after an \`exhausted\` or \`unknown\` line going on takes a new \`--limit <n>\` from the operator, and only when it prints none of the three, \`$start\`"
    else
        resume="$resume and \`$start\`"
    fi
    if [ "$held_how" = unsure ]; then
        # The commands below hold for the loop's own epic alone, which may be
        # another repository's, or have another name since a move (#10130).
        asked="\`$epic_epic\` alone does not say whose epic it is. Give the full reference, \`<owner>/<repo>#<number>\`, or the URL of the epic you mean, under its repository's present name. It matched the stopped run of $(epics_matched "$epic"). If its repository has moved, the operator goes on with that run by \`implement-epic loop-relocate --loop $2 --to <owner>/<repo>\`. The rest holds only if you mean $epic, and its repository has not moved: "
    fi
    if [ -n "$moved_pin" ]; then
        matched="$matched Or cancel the move to it with \`larch patch use $move_cancel --epic $epic\`."
    fi
    tab_value "$pin" version
    version="$said"
    tab_value "$pin" executable
    printf 'refused %sthe run of %s keeps the installation it started with: it needs larch %s (executable %s) at %s, as %s records; found %s (%s). First, in case an approval restoration is outstanding, %s. Restore the required installation, unchanged, then %s.%s Nothing was run, installed or changed.\n' \
        "$asked" "$epic" "$version" "$said" "$root" "$pin" \
        "$candidate" "$why" "$restore" "$resume" "$matched" >&2
    exit 1
}

# larch's state directory on this machine, in `said`.
state_directory() {
    case "${XDG_STATE_HOME:-}" in
        /*) said="$XDG_STATE_HOME/larch" ;;
        *) said="${HOME:-}/.local/state/larch" ;;
    esac
}

# Whether `loop-start` recorded, on this machine, the pin $3 for the loop or
# the loop id $2 of the epic $1. As in larch, a backslash in a name is itself.
is_recorded() {
    local line="" sha="" record=""
    sha="$(sha256_file "$3")"
    state_directory
    record="$said/implement-epic/installations/$(printf '%s' "$1" | sha256_file /dev/stdin)"
    [ -n "$sha" ] && [ -e "$record" ] || return 1
    if ! is_plain_text "$record"; then
        awk -F '\t' -v key="$2" -v sha="$sha" '$1 == key && $2 == sha { found = 1 } END { exit !found }' "$record" 2>/dev/null
        return
    fi
    while IFS= read -r line || [ -n "$line" ]; do
        case "$line$TAB" in "$2$TAB$sha$TAB"*) return 0 ;; esac
    done < "$record"
    return 1
}

# Whether this machine may have a move of any epic: not when no file that
# `move_records` reads has one. A file that is no plain text may. It starts
# nothing, for most machines have no move.
any_move() {
    local state="" record="" line=""
    state_directory
    state="$said/implement-epic"
    for record in "$state"/moves/loop-*; do
        [ ! -f "$record" ] || return 0
    done
    for record in "$state"/installations/*; do
        [ -e "$record" ] || continue
        is_plain_text "$record" || return 0
        while IFS= read -r line || [ -n "$line" ]; do
            case "$line" in moved:*) return 0 ;; esac
        done < "$record"
    done
    return 1
}

# Every record of an epic's moves, one `<file> <epic>` line each, and each one
# that only the evidence beside the epic's pins says there was: its file is gone
# or is of another epic. An evidence file that can't be read hides no other.
move_records() {
    local state="" record="" name="" epic=""
    state_directory
    state="$said/implement-epic"
    for record in "$state"/moves/loop-*; do
        [ -f "$record" ] || continue
        tab_value "$record" epic
        printf '%s\t%s\n' "$record" "$said"
    done
    for record in "$state"/installations/*; do
        [ -e "$record" ] || continue
        if ! is_plain_text "$record"; then
            awk -F '\t' 'index($1, "moved:") == 1 { print substr($1, 7) "\t" $2 }' "$record" 2>/dev/null || true
            continue
        fi
        while IFS= read -r name || [ -n "$name" ]; do
            case "$name" in moved:*) name="${name#moved:}" ;; *) continue ;; esac
            case "$name" in *"$TAB"*) epic="${name#*"$TAB"}" ;; *) epic="" ;; esac
            printf '%s\t%s\n' "${name%%"$TAB"*}" "${epic%%"$TAB"*}"
        done < "$record"
    done | while IFS="$TAB" read -r name epic; do
        tab_value "$state/moves/$name" epic
        [ "$said" = "$epic" ] || printf '%s\t%s\n' "$state/moves/$name" "$epic"
    done
}

# The newest move the record $1 holds, one value a line: where it stands by its
# loop's ledger (`prepared`, `taken`, `over` or `damaged`), whether the run with
# the session $2, the loop id $3 and the loop directory $4 ended before one of
# the moves (`before`), or has its session in the ledger (`since`) or not
# (`none`), the loop's directory, the root and the pin's SHA-256 it goes to, and
# what `larch patch use` cancels it with, by the move's own word that `--undo`
# prepared it. $5 is `key` for a session known by its key alone. Each move is
# judged by its own loop's ledger, which one that is over needs no more. It is
# `Move::stage` and `Move::supersedes` of
# crates/larch-core/src/implement_epic/installation_move.rs.
read_move() {
    awk -F '\t' -v id="$2" -v loop_id="$3" -v loop_dir="$4" -v by="$5" '
        # Whether the first of two session ids has the earlier start.
        function started_before(one, other) {
            return one ~ /^[0-9]+T[0-9]+Z/ && other ~ /^[0-9]+T[0-9]+Z/ \
                && substr(one, 1, 16) < substr(other, 1, 16)
        }
        NR == 1 && $0 != "moves\t1" { bad = 1; exit }
        $1 != "move" { next }
        NF != 13 || $2 !~ /^\// || $10 !~ /^\// || length($8) != 64 || length($11) != 64 \
            || ($13 != "-" && $13 != "undo" && $13 != "over") { bad = 1; exit }
        {
            file = $2 "/sessions.tsv"
            at = since = past = ended = before = known = wrong = 0
            while ((getline line < file) > 0) {
                split(line, cell, "\t")
                own = id != "" && cell[2] == id
                if (own) known = 1
                if (at) {
                    if (!since++ && cell[2] != cell[3]) wrong = 1
                    if (ended) past = 1
                    ended = cell[6] == "done" || cell[6] == "limit"
                    continue
                }
                if (own) before = 1
                if (cell[1] == $3 && cell[2] == $4 && cell[3] == $5 && cell[6] == "blocked") at = 1
            }
            close(file)
            if ($13 == "over") now = "over"
            else if (!at || wrong) now = "damaged"
            else if (!since) now = "prepared"
            else now = ended || past ? "over" : "taken"
            if (at) gone = before
            else gone = $13 == "over" && (id == $4 || loop_id == $5 || (loop_dir == $2 && (by == "key" ? started_before(id, $4) : !known)))
            if (!at && $13 != "over" && loop_dir != "") lost = 1
            if (gone) superseded = 1
            if (++count == 1) {
                stage = now
                ran = known ? "since" : "none"
                loop = $2; root = $10; pin = $11; origin = $7
                back = $13 == "undo"
            }
        }
        END {
            if (bad || !count) { print "damaged\nnone\n-\n-\n-\n-"; exit }
            if (lost) stage = "damaged"
            if (superseded) ran = "before"
            print stage "\n" ran "\n" loop "\n" root "\n" pin
            print back ? "\"" origin "\"" : "--undo"
        }' "$1" 2>/dev/null || printf 'damaged\nnone\n-\n-\n-\n-\n'
}

# Read the newest move of the record $1 into the variables `move_<what>`, for
# the run with the session $2, the loop id $3 and the loop directory $4; $5 is as
# `read_move` takes it.
load_move() {
    { IFS= read -r move_stage; IFS= read -r move_ran; IFS= read -r move_loop
      IFS= read -r move_root; IFS= read -r move_sha; IFS= read -r move_cancel; } <<EOF_MOVE
$(read_move "$1" "$2" "$3" "$4" "${5:-}")
EOF_MOVE
}

refuse_moved() {
    printf 'refused %s. Nothing was run, installed or changed.\n' "$1" >&2
    exit 1
}

# The records of the moves of the epic that the `implement-epic` command $1 is
# of, one `<file> <epic> <its loop>` line each: by its run or its loop, else by
# its epic argument when that says whose epic it is.
records_of_command() {
    local verb="$1" record="" match="" epic="" loop=""
    if [ "$verb" != loop-start ] && [ -n "$epic_run" ]; then
        tab_value "$epic_run/run.tsv" loop
        loop="$said"
        first_line "$epic_run/epic"
        epic="$said"
    elif [ "$verb" != loop-start ] && [ -n "$epic_loop" ]; then
        loop="$epic_loop"
        first_line "$loop/epic"
        epic="$said"
    elif [ -z "$epic_epic" ]; then
        return 0
    fi
    while IFS="$TAB" read -r record match; do
        [ -n "$record" ] || continue
        if [ -n "$epic$loop" ]; then
            [ "$match" = "$epic" ] || continue
            # The same reference on another host is another epic.
            case "${loop##*/}" in "${record##*/}") ;; loop-*) continue ;; esac
            printf '%s\t%s\t%s\n' "$record" "$match" "$loop"
        elif [ "$(epic_match "$epic_epic" "$match" "$record")" = sure ]; then
            printf '%s\t%s\t%s\n' "$record" "$match" "$epic_scratch/implement-epic/${record##*/}"
        fi
    done <<EOF_RECORDS
$(move_records)
EOF_RECORDS
}

# The run directory of the continuation a `loop-start` goes on from: the one it
# is given, else the one that `loop-end` left for a loop that ended at its limit.
continued_run() {
    local how="" loop="" file="$epic_continuation"
    if [ -z "$file" ]; then
        while IFS="$TAB" read -r how loop file; do
            case "$file" in ''|-) file="" ;; *) break ;; esac
        done <<EOF_LOOPS || return 1
$(loops_going_on "$epic_scratch" "$epic_epic")
EOF_LOOPS
    fi
    [ -z "$file" ] || owner_of_continuation "$file"
}

# Hold an `implement-epic` command to the moves of its epic's run to another
# installation (#9917), whatever its scratch directory. While a move waits for
# its first session, no verb of the run goes on; once it is taken, nothing of
# the run before it does. An epic argument that does not say whose epic it is,
# is left to larch, which checks the same once it has resolved it.
check_moves() {
    local verb="$1" records="" record="" epic="" loop="" run="$epic_run" shown="" of="" of_loop="" of_dir="" by="" bound="" give_up="" words="" asap=""
    any_move || return 0
    records="$(records_of_command "$verb")"
    [ -n "$records" ] || return 0
    find_sha_command
    if [ "$verb" = loop-start ]; then
        [ -n "$epic_scratch" ] || return 0
        run="$(continued_run)"
    fi
    if [ -n "$run" ]; then
        shown="$run"
        tab_value "$run/run.tsv" id
        of="$said"
        tab_value "$run/run.tsv" loop_id
        of_loop="$said"
        tab_value "$run/run.tsv" loop
        of_dir="$said"
    elif [ "$verb" = record-session ] && [ -n "$epic_key" ]; then
        shown="session $epic_key"
        of="$epic_key"
        by=key
        # What the key is bound to on this machine; larch refuses one of no form.
        case "$epic_key" in
            *[!0-9A-Za-z-]*) ;;
            *)
                state_directory
                bound="$said/implement-epic/bindings/$epic_key"
                ;;
        esac
    fi
    while IFS="$TAB" read -r record epic loop; do
        [ -f "$record" ] || refuse_moved "the run of $epic: larch cannot tell which installation it moved to. $record is missing: put it back as it was"
        if [ -n "$bound" ] && tab_value "$bound" epic && [ "$said" = "$epic" ]; then
            tab_value "$bound" loop_id
            of_loop="$said"
            tab_value "$bound" loop
            of_dir="$said"
        fi
        load_move "$record" "$of" "$of_loop" "$of_dir" "$by"
        case "$move_stage" in
            damaged)
                words="give up the moved run of $epic"
                [ "$move_loop" = - ] || [ -e "$move_loop/sessions.tsv" ] \
                    || give_up=". When they are lost for good, give the move up: once the operator typed \`$words\` as a whole message, \`larch patch use --give-up --epic $epic --words '$words'\`"
                refuse_moved "the run of $epic: larch cannot tell which installation it moved to. Put $record and the ledger $move_loop/sessions.tsv back as they were${give_up}"
                ;;
            prepared)
                asap=""
                if is_urgent "$move_loop"; then asap=" --asap"; fi
                [ "$verb" = loop-start ] || refuse_moved "the run of $epic is to go on with larch at $move_root, and its next session is not started: start it with \`claude --plugin-dir $move_root\` and \`/implement-epic $epic$asap\`, or cancel the move with \`larch patch use $move_cancel --epic $epic\`"
                ;;
        esac
        if [ "$move_ran" = before ] || { [ -n "$shown" ] && [ "$move_ran" = none ] && [ "$move_stage" = taken ]; }; then
            refuse_moved "$shown, which is superseded: the run of $epic went on with larch at $move_root in the loop $move_loop, so nothing more is done with that one"
        fi
        if [ "$move_stage" = taken ] && [ "$(sha256_file "$move_loop/installation.tsv" 2>/dev/null)" != "$move_sha" ]; then
            refuse_moved "the run of $epic: $move_loop/installation.tsv is not the record of larch at $move_root, which the run moved to. Put it back as it was"
        fi
        if [ "$verb" = loop-start ] && [ "$move_stage" != over ] && [ "$(real_directory "$loop")" != "$move_loop" ]; then
            refuse_moved "the run of $epic goes on in $move_loop with larch at $move_root: start it with the scratch directory ${move_loop%/*/*}"
        fi
    done <<EOF_COMMAND
$records
EOF_COMMAND
}

# Whether a move of the `implement-epic` command $2's epic names the plugin
# root $1, by a pin that the move kept and that every file there still meets.
# `approvals restore` names no epic, so any epic's move will do.
root_of_move() {
    local root="$1" records="" record="" rest="" epic="" sha="" pin="" kept=""
    shift
    state_directory
    kept="$said/implement-epic/moves/pins"
    find_sha_command
    read_epic_options "$@"
    if [ "$1" = approvals ] && [ "${2:-}" = restore ]; then
        records="$(move_records)"
    elif [ "$1" = loop-start ]; then
        # A number does not say whose epic it is. The root is still one that a
        # move names, and larch judges the epic once it has resolved it.
        records="$(move_records | while IFS="$TAB" read -r record epic; do
            [ -z "$(epic_match "$epic_epic" "$epic" "$record")" ] || printf '%s\t%s\n' "$record" "$epic"
        done)"
    else
        records="$(records_of_command "$1")"
        # A GitLab reference does not say its host, and is whole all the same.
        case "$epic_epic" in
            ?*"&"*)
                [ -n "$records$epic_run$epic_loop" ] \
                    || records="$(move_records | awk -F '\t' -v epic="$epic_epic" '$2 == epic')"
                ;;
        esac
    fi
    while IFS="$TAB" read -r record rest; do
        [ -f "$record" ] || continue
        while IFS= read -r sha; do
            pin="$kept/$sha"
            if [ -n "$sha" ] && [ "$(sha256_file "$pin" 2>/dev/null)" = "$sha" ] \
                && tab_value "$pin" root && [ "$said" = "$root" ] && [ -z "$(installation_fault "$pin")" ]; then
                return 0
            fi
        done <<EOF_PINS
$(awk -F '\t' -v root="$root" '
    $1 != "move" || NF != 13 { next }
    $7 == root { print $8 }
    $10 == root { print $11 }' "$record")
EOF_PINS
    done <<EOF_RECORDS
$records
EOF_RECORDS
    return 1
}

# Whether a move of the epic $1, whose loop is $2, names the root $3 with the
# very pin $4 as an installation of its run: the one reason to run a larch
# outside this one's plugin cache. A patched copy also has to meet its receipt.
named_by_move() {
    local record="" patch=""
    state_directory
    record="$said/implement-epic/moves/${2##*/}"
    [ -f "$record" ] && tab_value "$record" epic && [ "$said" = "$1" ] || return 1
    patch="$(awk -F '\t' -v root="$3" -v pin="$(sha256_file "$4")" '
        $1 != "move" || NF != 13 { next }
        $7 == root && $8 == pin { print $9; exit }
        $10 == root && $11 == pin { print $12; exit }' "$record")"
    [ -n "$patch" ] || return 1
    [ "$patch" = - ] || check_copy "$3"
}

# Each installed file of the plugin root $1 that a run reads, as `<sha> <path>`
# lines in order, those whose settings the pin $2 saved left out.
installed_files() (
    parts=""
    CDPATH='' cd -- "$1" || exit 1
    for part in .claude-plugin agents docs hooks scripts skills; do
        [ ! -e "$part" ] && [ ! -L "$part" ] || parts="$parts $part"
    done
    [ -n "$parts" ] || exit 0
    digest="$sha_command"
    [ "$digest" != shasum ] || digest="shasum -a 256"
    # shellcheck disable=SC2086 # fixed words, split on purpose
    {
        find $parts ! -type d ! -type f -exec printf 'no plain file: %s\n' {} \;
        find $parts -type f ! -name .DS_Store -exec $digest {} +
    } | awk '
        NR == FNR { split($0, cell, "\t"); if (cell[1] == "saved") saved[cell[3]] = 1; next }
        !(substr($0, 67) in saved) { print substr($0, 1, 64) " " substr($0, 67) }
    ' "$2" - | LC_ALL=C sort
)

# What of the installation the pin $1 names is not there unchanged; nothing
# when all of it is.
installation_fault() {
    local pin="$1"
    local root="" needed="" digest=""
    tab_value "$pin" root
    root="$said"
    if [ ! -d "$root" ] || [ -L "$root" ] || [ -L "$root/bin" ] \
        || [ ! -f "$root/bin/larch" ] || [ -L "$root/bin/larch" ]; then
        printf 'the required one is no longer installed\n'
        return 0
    fi
    digest="$(sha256_file "$root/bin/larch")" || :
    tab_value "$pin" executable
    if [ "$digest" != "$said" ]; then
        printf 'the required one has changed: executable\n'
        return 0
    fi
    needed="$(awk -F '\t' '
        $1 == "saved" { saved[$3] = 1 }
        $1 == "file" { sha[$3] = $2 }
        END { for (path in sha) if (!(path in saved)) print sha[path] " " path }
    ' "$pin" | LC_ALL=C sort)"
    if [ "$(installed_files "$root" "$pin")" != "$needed" ]; then
        printf 'the required one has changed: an installed file\n'
    fi
}

# An /implement-epic run keeps the installation it started with (#9735).
# Before an executable is run or installed for a command of such a run, this
# script finds the run's pin. With a pin of this plugin root, only that very
# executable runs. With a pin of another root in the same plugin cache, or
# one a move of the run names, whose
# record `loop-start` left here, only that installation runs, once every file
# of it is compared: `kept_root` is its root. An epic argument that does not
# say whose epic it is never chooses one. Else nothing runs. `held_dir`,
# `held_loop` and `held_how` are the pin's, for a later refusal.
check_run_pins() {
    local candidate="$1"
    local here="" pins="" dir="" key="" loop="" pin="" root="" digest="" epic="" beside="" why=""
    shift
    [ "${1:-}" = implement-epic ] && [ "$#" -ge 2 ] || return 0
    shift
    # These verbs work with any installed larch.
    case "$1" in stop-jobs|loop-hold|loop-relocate) return 0 ;; esac
    if [ "$1" = approvals ] && [ "${2:-}" = restore ]; then
        return 0
    fi
    read_epic_options "$@"
    check_moves "$1"
    # It runs before a loop keeps any installation, and with any one after.
    [ "$1" != migrate ] || return 0
    pins="$(pins_of_command "$@")"
    [ -n "$pins" ] || return 0
    here="$(real_directory "$plugin_root")"
    find_sha_command
    while IFS="$TAB" read -r dir key loop held_how; do
        pin="$dir/installation.tsv"
        if [ "$key" = moved ]; then
            state_directory
            load_move "$said/implement-epic/moves/${dir##*/}" "" "" ""
            pin="$said/implement-epic/moves/pins/$move_sha"
            moved_pin="$pin"
            [ "$(sha256_file "$pin" 2>/dev/null)" = "$move_sha" ] \
                || refuse_pinned "$dir" "$loop" "$candidate" "the record of the installation the run moves to is missing or has changed" false
        fi
        tab_value "$pin" root
        root="$said"
        tab_value "$pin" executable
        digest="$said"
        first_line "$dir/epic"
        epic="$said"
        if [ -z "$root" ] || [ "${#digest}" -ne 64 ]; then
            refuse_pinned "$dir" "$loop" "$candidate" "the run's installation record cannot be read" false
        fi
        if [ -n "$held_dir" ] && first_line "$held_dir/epic" && [ "$said" = "$epic" ] \
            && ! cmp -s "$held_pin" "$pin"; then
            refuse_pinned "$dir" "$loop" "$candidate" "the run and its loop record two installations" false
        fi
        held_dir="$dir"
        held_loop="$loop"
        held_pin="$pin"
        if [ "$key" = "!" ]; then
            refuse_pinned "$dir" "$loop" "$candidate" "the run, its run.tsv and its loop do not name the same epic" false
        fi
        # shellcheck disable=SC2016 # the backquotes are the message's own
        case "$key" in
            /*|moved) ;;
            # A run's copy is no authority, whichever root it names.
            *)
                is_recorded "$epic" "$key" "$pin" \
                    || refuse_pinned "$dir" "$loop" "$candidate" 'this machine has no record that `loop-start` wrote this installation record' false
                ;;
        esac
        if [ "$root" = "$here" ]; then
            if [ ! -f "$candidate" ] || [ -L "$candidate" ]; then
                refuse_pinned "$dir" "$loop" "$candidate" "no plain executable is there"
            fi
            if [ "$(sha256_file "$candidate")" != "$digest" ]; then
                refuse_pinned "$dir" "$loop" "$candidate" "it is another executable"
            fi
            # Another installation's script guards this one, which may check
            # nothing itself.
            if [ "$root" != "$(resolve_plugin_root_from_script)" ]; then
                why="$(installation_fault "$pin")"
                [ -z "$why" ] || refuse_pinned "$dir" "$loop" "$candidate" "$why"
            fi
            continue
        fi
        if [ "$held_how" = unsure ]; then
            refuse_pinned "$dir" "$loop" "$candidate" "it is another installation" false
        fi
        parent_of "$root"
        beside="$said"
        parent_of "$here"
        if [ "$beside" != "$said" ]; then
            named_by_move "$epic" "$loop" "$root" "$pin" \
                || refuse_pinned "$dir" "$loop" "$candidate" "it is installed at another place" false
        fi
        # shellcheck disable=SC2016 # the backquotes are the message's own
        [ "$key" = moved ] || is_recorded "$epic" "$key" "$pin" \
            || refuse_pinned "$dir" "$loop" "$candidate" 'this machine has no record that `loop-start` wrote this installation record' false
        why="$(installation_fault "$pin")"
        [ -z "$why" ] || refuse_pinned "$dir" "$loop" "$candidate" "$why" false
        kept_root="$root"
    done <<EOF_PINS
$pins
EOF_PINS
}

# When callers invoke this shim by absolute path without exporting
# CLAUDE_PLUGIN_ROOT (direct /design fences), derive the plugin root as the
# parent of this script's resolved scripts/ directory. Explicit CLAUDE_PLUGIN_ROOT
# still wins.
resolve_plugin_root_from_script() {
    local script_path=""
    local candidate=""
    script_path="${BASH_SOURCE[0]:-$0}"
    parent_of "$script_path"
    candidate="$(
        CDPATH='' cd -- "$said" || die "unable to resolve scripts directory from bootstrap script path"
        { cd -P .. && pwd -P; } || die "unable to derive CLAUDE_PLUGIN_ROOT from script location"
    )" || exit 1
    printf '%s\n' "$candidate"
}

# Whether the plugin root $1 is, or says it is, a local patched copy: `larch
# patch build` puts one at <state>/larch/patches/<id>/runtime, with its receipt
# beside it. A copy that lost its manifest or was put elsewhere counts too.
is_patch_root() {
    case "$1" in
        */larch/patches/*/runtime) return 0 ;;
    esac
    [ -e "$1/patch.json" ] || [ -L "$1/patch.json" ]
}

refuse_patch() {
    [ "${LARCH_BOOTSTRAP_NO_INSTALL:-}" != 1 ] || exit "$LARCH_NO_INSTALL_EXIT"
    die "refused the local patched copy: $1. Use the installed release, or build the copy again"
}

# Prove the place, manifest and executable of the patched copy at $1 by its
# receipt, which holds exactly the lines written here, by `receipt` in
# crates/larch-cli/src/patch_commands/copy.rs. `larch patch use` checks every
# other file.
check_copy() {
    local root="$1" state="" copy="" receipt="" part="" digests=""
    state_directory
    state="$(real_directory "$said/patches")"
    copy="${root%/runtime}"
    [ -n "$state" ] && [ "$copy" != "$root" ] && [ "${copy%/*}" = "$state" ] \
        || refuse_patch "it is not in this machine's own patches directory"
    receipt="$copy/receipt"
    for part in "$receipt" "$root/patch.json" "$root/bin/larch"; do
        [ -f "$part" ] && [ ! -L "$part" ] && [ -O "$part" ] || refuse_patch "${part##*/} is missing or is no plain file of yours"
    done
    [ ! -L "$root/bin" ] || refuse_patch "its bin is a link"
    find_sha_command
    if [ "$sha_command" = shasum ]; then
        digests="$(cd -- "$root" && shasum -a 256 patch.json bin/larch)" || refuse_patch "its files cannot be read"
    else
        digests="$(cd -- "$root" && "$sha_command" patch.json bin/larch)" || refuse_patch "its files cannot be read"
    fi
    # Byte for byte: a command substitution would drop line ends.
    printf 'larch-patch-receipt 1\nroot %s\n%s\n' "$root" "$digests" | cmp -s - "$receipt" \
        || refuse_patch "its receipt, manifest or executable has changed"
    [ -n "$(find "$receipt" -prune -perm 600)" ] || refuse_patch "its receipt is not private (mode 600)"
}

# Hold a command of a patched copy to that copy, before anything in it runs.
# One command goes by the script of another installation: an `implement-epic`
# one of an epic whose move names this plugin root, for the session that was
# handed over still has the other one's `CLAUDE_PLUGIN_ROOT` (#9917).
check_patch() {
    local script_root="${BASH_SOURCE[0]:-$0}" override="${LARCH_BINARY:-}"
    case "$script_root" in
        /*) script_root="${script_root%/*}"; script_root="${script_root%/scripts}" ;;
        *) script_root="$(resolve_plugin_root_from_script)" ;;
    esac
    # An installed release's script may get an override that lies in a copy.
    if [ -n "$override" ] && is_patch_root "${override%/*/*}"; then
        refuse_patch "LARCH_BINARY must be unset"
    fi
    is_patch_root "$plugin_root" || is_patch_root "$script_root" || return 0
    script_root="$(resolve_plugin_root_from_script)"
    if [ "$script_root" != "$plugin_root" ]; then
        if [ "${1:-}" != implement-epic ] || [ "$#" -lt 2 ] || ! root_of_move "$plugin_root" "${@:2}"; then
            refuse_patch "its scripts/larch.sh and CLAUDE_PLUGIN_ROOT must be of the same copy"
        fi
        ! is_patch_root "$script_root" || check_copy "$script_root"
    fi
    [ -z "$override" ] || refuse_patch "LARCH_BINARY must be unset"
    ! is_patch_root "$plugin_root" || check_copy "$plugin_root"
    patched=true
}

main() {
    local version=""
    local target=""
    local override="${LARCH_BINARY:-}"
    local no_install="${LARCH_BOOTSTRAP_NO_INSTALL:-}"

    withhold_credentials "$@"
    if [ "${1:-}" = "--preflight-release" ]; then
        [ "$#" -eq 2 ] || die "--preflight-release requires exactly one version"
        preflight_release "$2" true
        return 0
    fi
    if [ "${1:-}" = "--release-executable" ]; then
        [ "$#" -eq 2 ] || die "--release-executable requires exactly one version"
        preflight_release "$2" false
        return 0
    fi
    if [ "${1:-}" = "--latest-stable-version" ]; then
        [ "$#" -eq 1 ] || die "--latest-stable-version accepts no arguments"
        latest_stable_version
        return 0
    fi

    plugin_root="${CLAUDE_PLUGIN_ROOT:-}"
    if [ -z "$plugin_root" ]; then
        plugin_root="$(resolve_plugin_root_from_script)"
    fi
    while [ "$plugin_root" != "/" ] && [ "${plugin_root%/}" != "$plugin_root" ]; do
        plugin_root="${plugin_root%/}"
    done
    validate_absolute_path "CLAUDE_PLUGIN_ROOT" "$plugin_root"
    [ -d "$plugin_root" ] && [ ! -L "$plugin_root" ] || die "CLAUDE_PLUGIN_ROOT is not a real directory"
    # Export the validated root so the exec'd binary and children see the same
    # value when the shim derived it (or stripped trailing slashes).
    export CLAUDE_PLUGIN_ROOT="$plugin_root"
    check_patch "$@"
    check_run_pins "${override:-$plugin_root/bin/larch}" "$@"
    if [ -n "$kept_root" ]; then
        if [ "$2" = loop-start ]; then
            # The driver starts again with the kept installation's own text.
            printf 'installation\t%s\t%s\n' "$kept_root" "$kept_root/skills/implement-epic/SKILL.md"
            return 0
        fi
        export CLAUDE_PLUGIN_ROOT="$kept_root"
        unset LARCH_BINARY
        run_binary "$kept_root/bin/larch" "$@"
    fi
    if ! version="$(read_plugin_version "$plugin_root/.claude-plugin/plugin.json")"; then
        [ -z "$held_dir" ] || refuse_pinned "$held_dir" "$held_loop" "$plugin_root" "its plugin manifest cannot be read"
        exit 1
    fi
    target="$(resolve_target)"

    if [ -n "$override" ]; then
        if [ "$no_install" = "1" ]; then
            (validate_absolute_path "LARCH_BINARY" "$override") 2>/dev/null \
                || exit "$LARCH_NO_INSTALL_EXIT"
        else
            validate_absolute_path "LARCH_BINARY" "$override"
        fi
        if binary_is_verified "$override" "$version" "$target"; then
            run_binary "$override" "$@"
        fi
        [ -z "$held_dir" ] || refuse_pinned "$held_dir" "$held_loop" "$override" "it is the kept executable, and it does not run as the plugin's version"
        [ "$no_install" = "1" ] && exit "$LARCH_NO_INSTALL_EXIT"
        binary_matches_version "$override" "$version" || die "LARCH_BINARY is not an executable for plugin version $version"
        die "LARCH_BINARY self-check does not match $version for $target"
    fi

    bin_dir="$plugin_root/bin"
    binary_path="$bin_dir/larch"
    if [ -e "$binary_path" ] || [ -L "$binary_path" ]; then
        if binary_is_verified "$binary_path" "$version" "$target"; then
            run_binary "$binary_path" "$@"
        fi
        # Nothing is ever installed into a patched copy.
        [ "$patched" = false ] || refuse_patch "its executable does not run as larch $version for $target"
        [ "$no_install" = "1" ] && exit "$LARCH_NO_INSTALL_EXIT"
        [ -f "$binary_path" ] && [ ! -L "$binary_path" ] || die "existing larch binary is not a regular file"
    fi

    [ "$no_install" = "1" ] && exit "$LARCH_NO_INSTALL_EXIT"
    [ -z "$held_dir" ] || refuse_pinned "$held_dir" "$held_loop" "$binary_path" "it is the kept executable, and it does not run as the plugin's version"

    if [ -e "$plugin_root/.git" ] || [ -L "$plugin_root/.git" ]; then
        die "local --plugin-dir checkout needs an explicit build: run 'cargo build --locked --release --package larch-cli' and set LARCH_BINARY to target/release/larch"
    fi

    plugin_data="${CLAUDE_PLUGIN_DATA:-}"
    [ -n "$plugin_data" ] || die "CLAUDE_PLUGIN_DATA is required for the bounded bootstrap lock"
    while [ "$plugin_data" != "/" ] && [ "${plugin_data%/}" != "$plugin_data" ]; do
        plugin_data="${plugin_data%/}"
    done
    validate_absolute_path "CLAUDE_PLUGIN_DATA" "$plugin_data"
    require_commands
    acquire_lock

    if [ -e "$binary_path" ] || [ -L "$binary_path" ]; then
        [ -f "$binary_path" ] && [ ! -L "$binary_path" ] || die "existing larch binary is not a regular file"
        if binary_is_verified "$binary_path" "$version" "$target"; then
            run_binary "$binary_path" "$@"
        fi
    fi

    mkdir -p -- "$bin_dir"
    [ -d "$bin_dir" ] && [ ! -L "$bin_dir" ] || die "plugin bin path is not a real directory"
    chmod 700 "$bin_dir"
    stage_parent="$bin_dir"
    stage_dir="$(mktemp -d "$stage_parent/.larch-bootstrap.XXXXXX")"
    case "$stage_dir" in
        "$stage_parent"/.larch-bootstrap.*) ;;
        *) die "mktemp returned a staging path outside the plugin bin directory" ;;
    esac
    [ -d "$stage_dir" ] && [ ! -L "$stage_dir" ] || die "bootstrap staging path is unsafe"
    install_release_binary "$version" "$target"
    # An upgrade is made by the earlier release, which doesn't bring the account
    # launchers up to this one. It shows what is said here on stderr.
    if [ "$plugin_root" -ef "${HOME:-}/.claude/plugins/cache/larch-local/larch/$version" ]; then
        "$binary_path" accounts refresh-launchers >&2 </dev/null \
            || printf 'larch bootstrap: the account launchers were not checked\n' >&2
    fi
    run_binary "$binary_path" "$@"
}

main "$@"
