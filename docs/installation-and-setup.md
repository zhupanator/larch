# Installation and Setup

> **New to larch?** Set up your repository first. [Preparing Your Repository](preparing-your-repo.md) covers the instruction files, guardrails, and relevant-checks contract that larch, and coding agents generally, rely on.

## Pre-requisites

### Platform

Larch's Rust executable ships only for Apple Silicon macOS
(`aarch64-apple-darwin`, macOS 11.0 or newer). The bootstrap fails closed on
Intel macOS, Linux, and Windows.

### Authentication

Set up GitHub and Google credentials before starting larch.

#### GitHub

Install the [GitHub CLI](https://cli.github.com/) and authenticate it:

```bash
gh auth login
```

Larch invokes the fixed `gh auth token --hostname github.com` credential lookup
through its typed process boundary. The authenticated Rust adapter uses the
returned credential for GitHub API requests and never falls back to `gh api`.
Larch does not read `LARCH_GH_TOKEN`, `GH_TOKEN`, or `GITHUB_TOKEN` itself. The
active session must hold every permission required by the operation. `/release`
policy checks need repository Administration read permission and need
Administration write only when they must enable a disabled setting.

Verify the setup without printing the token:

```bash
gh auth status
gh auth token --hostname github.com >/dev/null
```

The second command succeeds silently when the active `gh` session can provide
a token. Neither command prints the credential.

See the [GitHub credential and transport security contract](security/supply-chain-credentials-and-services.md#github-credential-and-transport-boundary)
for the runtime guarantees and residual limits.

#### GitLab

GitLab support needs the [GitLab CLI](https://gitlab.com/gitlab-org/cli)
(`glab`), installed and logged in to the GitLab host. Larch reads the token
from `glab` and calls the GitLab APIs itself. Log in with the host named
explicitly, for gitlab.com or a self-managed instance:

```bash
glab auth login --hostname gitlab.example.com
```

Larch talks to the host of the repository's `origin` remote, which it treats
as GitLab when `glab` is logged in to it or when `LARCH_GITLAB_HOST` names it.
Its only credential source is
`glab config get token --host <host>`. Larch does not read `GITLAB_TOKEN`,
`GITLAB_ACCESS_TOKEN`, or `OAUTH_TOKEN`. The token needs the `api` scope for
writes. Larch needs GitLab 18.1 or later.

See the [GitLab credential and transport security contract](security/supply-chain-credentials-and-services.md#gitlab-credential-and-transport-boundary)
for the runtime guarantees.

#### Google Application Default Credentials

Google-backed larch features require [Application Default Credentials (ADC)](https://cloud.google.com/docs/authentication/provide-credentials-adc).
Running `gcloud auth login` does not create ADC. For local development, create
them with:

```bash
gcloud auth application-default login
```

By default, ADC are stored at
`~/.config/gcloud/application_default_credentials.json` on macOS and Linux,
and at `%APPDATA%\gcloud\application_default_credentials.json` on Windows.
Set [`GOOGLE_APPLICATION_CREDENTIALS`](https://cloud.google.com/docs/authentication/provide-credentials-adc#local-dev)
to select another credential file. An attached service account or workload
identity can also provide ADC without a local file.

On macOS or Linux, verify a local ADC file is readable and verify ADC without
printing an access token:

```bash
test -r "$HOME/.config/gcloud/application_default_credentials.json"
gcloud auth application-default print-access-token >/dev/null
```

Both commands succeed silently when the expected local file is readable and
ADC can obtain an access token. The second command is an optional operator
setup check. Larch does not run `gcloud` during service calls. GitHub-backed
Rust service calls require an authenticated `gh` session: their only runtime
`gh` invocation is the fixed `gh auth token --hostname github.com` lookup, and
the authenticated Rust adapter makes API requests directly. `gh api` is never a
service fallback. The clean-install `gh` in `scripts/larch.sh` only downloads
and verifies the release binary and is separate from runtime service access.

The Rust credential boundary follows the standard ADC order: the file named by
`GOOGLE_APPLICATION_CREDENTIALS`, the well-known local ADC file, then the
attached-service-account metadata service. It requires each service adapter to
request explicit Google OAuth scopes. The official Google authentication layer
owns access-token caching and refresh. Larch does not copy ADC files, print or
persist access tokens, or provide a separate credential store.

External-account ADC must use Google's documented token and provider endpoints.
Executable subject-token sources, custom impersonation endpoints, custom cloud
universes, and `GCE_METADATA_HOST` overrides fail closed in production.

See the [Google ADC security contract](security/supply-chain-credentials-and-services.md#google-application-default-credentials)
for the runtime guarantees and residual limits.

#### S3 and R2 credentials

Rust-owned lifecycle, standalone publication, synchronization, and preflight
commands use the official AWS SDK and its non-process credential chain for S3
and Cloudflare R2. No run-log runtime path shells out to the AWS CLI. For S3,
a profile, environment credentials, or an attached role may supply access.
Verify the exact bucket-root operation without printing object names:

```bash
aws s3 ls s3://<bucket> >/dev/null
```

R2 uses S3-compatible credentials. Set `AWS_ACCESS_KEY_ID` and
`AWS_SECRET_ACCESS_KEY` through your normal secret-management path. Also set:

```bash
export LARCH_R2_ACCOUNT_ID="<32-lowercase-hex-account-id>"
export LARCH_R2_ENDPOINT="https://${LARCH_R2_ACCOUNT_ID}.r2.cloudflarestorage.com"
```

Do not place credentials in `LARCH_STORAGE_BASE_URI`. See the
[object-storage credential contract](security/supply-chain-credentials-and-services.md#object-storage-credentials-and-transport).

### Install
- **Anthropic / Claude Code**: `curl -fsSL https://claude.ai/install.sh | bash`
- **OpenAI / Codex**: `npm install -g @openai/codex`
- **Cursor / Cursor CLI** (larch uses it only as an agent, but the whole editor package needs to be installed)
- **git**: version control (used by all skills)
- **gh**: [GitHub CLI](https://cli.github.com/), authenticated with repo write access (`gh auth login`). The installed version must provide `gh release verify`, `gh attestation verify`, and immutable release metadata. Larch uses these commands for the first Rust binary install, PR creation, CI monitoring, and merge automation.
- **glab** (GitLab repositories only): [GitLab CLI](https://gitlab.com/gitlab-org/cli), logged in to the GitLab host (`glab auth login --hostname <host>`). See [GitLab](#gitlab).
- **jq**: [JSON processor](https://jqlang.github.io/jq/). The `larch-accounts` command needs it too.

## Auth
All vendor agents work with either web login or API tokens.
### API Token Use
Set these environment variables in the shell where you run `claude`:
- `ANTHROPIC_API_KEY`
- `OPENAI_API_KEY`
- `CURSOR_API_KEY`
### Web login
Log in through the web for each of the three vendors.
### Helpful Aliases
To easily choose between API key use and web login use for Claude Code, I recommend defining aliases that choose the model and undefine the API key for web-based login.  e.g.:
```bash
# claude with sonnet 4.6 API Token
alias c='git fetch && git rebase && [ -z "$(git stash list)" ] && ENABLE_PROMPT_CACHING_1H=1 claude --model "claude-sonnet-4-6[1m]" --settings='\''{"apiKeyHelper": "echo $ANTHROPIC_API_KEY"}'\'' || echo "Stash is not empty"'

# claude with Opus 5.6 API Token
alias opus='git fetch && git rebase && [ -z "$(git stash list)" ] && claude --model "claude-opus-5-6" --effort high --settings='\''{"apiKeyHelper": "echo $ANTHROPIC_API_KEY"}'\'' || echo "Stash is not empty"'

# claude with Fable 5 API Token
alias fable='git fetch && git rebase && [ -z "$(git stash list)" ] && claude --model "claude-fable-5" --effort high --settings='\''{"apiKeyHelper": "echo $ANTHROPIC_API_KEY"}'\'' || echo "Stash is not empty"'

# claude with sonnet 5 web login
alias cm='git fetch && git rebase && [ -z "$(git stash list)" ] && env -u ANTHROPIC_API_KEY claude --model "claude-sonnet-5" || echo "Stash is not empty"'

# claude with Opus 5.6 API web login
alias opusm='git fetch && git rebase && [ -z "$(git stash list)" ] && env -u ANTHROPIC_API_KEY claude --model "claude-opus-5-6[1m]" --effort high || echo "Stash is not empty"'

# claude with Fable 5 API Token
alias fablem='git fetch && git rebase && [ -z "$(git stash list)" ] && env -u ANTHROPIC_API_KEY claude --model "claude-fable-5" --effort high || echo "Stash is not empty"'
```

## Larch Installation
Larch is distributed as a [Claude Code plugin](https://code.claude.com/docs/en/plugin-marketplaces).
### Install
Do this once, in a terminal. It registers the marketplace, installs the plugin for your user, installs and verifies the release's executable, and writes the `larch-accounts` command to `~/.local/bin`:

```bash
(
  set -e
  unset CLAUDE_CONFIG_DIR
  export CLAUDE_CODE_PLUGIN_CACHE_DIR="$HOME/.claude/plugins"
  claude plugin marketplace add https://raw.githubusercontent.com/zhupanator/larch/main/.claude-plugin/marketplace.json
  claude plugin install larch@larch-local
  plugins="$HOME/.claude/plugins"
  listed=$(claude plugin list --json) || { echo "claude plugin list failed, so larch can't be found; try again" >&2; exit 1; }
  root=$(printf '%s\n' "$listed" | jq -r '[.[] | select(.id == "larch@larch-local" and .scope == "user") | .installPath] | if length == 1 then .[0] else "" end') || root=
  version=${root##*/}
  printf '%s' "$version" | tr '\n' ' ' | grep -Eqx '(0|[1-9][0-9]*)([.](0|[1-9][0-9]*)){2}' || root=
  [ "$root" = "$plugins/cache/larch-local/larch/$version" ] || root=
  real=$(cd "$plugins" 2>/dev/null && pwd -P) || root=
  [ "$(cd "$root/scripts" 2>/dev/null && pwd -P)" = "$real/cache/larch-local/larch/$version/scripts" ] || root=
  [ ! -L "$root/scripts/larch.sh" ] && [ -x "$root/scripts/larch.sh" ] || root=
  [ ! -L "$root/.claude-plugin" ] && [ ! -L "$root/.claude-plugin/plugin.json" ] || root=
  [ "$(jq -r .version "$root/.claude-plugin/plugin.json" 2>/dev/null)" = "$version" ] || root=
  [ -n "$root" ] || { echo "larch is not installed for this user, or not as one whole release; install it as docs/installation-and-setup.md says" >&2; exit 1; }
  export CLAUDE_PLUGIN_ROOT="$root" CLAUDE_PLUGIN_DATA="$HOME/.claude/plugins/data/larch-larch-local"
  "$root/scripts/larch.sh" accounts install-launcher
)
```

Then start `claude` and run `/larch-accounts`, or run `larch-accounts` in the terminal. See [Set up accounts](#set-up-accounts). If the procedure stops, correct what it names and run it again: each command can be repeated.

This one installation serves every Claude configuration directory. Don't install larch a second time under another one. Until the executable is installed and verified, larch's hooks refuse edits and commands in a session.

The remote marketplace fetches only the checked runtime projection under
`plugin/`, pinned to the `stable` branch. That branch moves only when a release
is cut, and always to the tagged projection commit. That commit's first parent
is the merged release commit on `main`. An install therefore receives the
plugin content and the executable derived from the same tagged commit. Merges
to `main` between releases do not change what an install receives. Both its
fetch and the installed cache exclude Rust source,
repository linters, tests, release automation, and CI support files. Runtime
commands are provided by the release-matched `larch` executable. The projection
includes the root security policy, the
[security reference index](security/README.md), and every focused security
reference used by shipped skills.

### Git prerequisite

Keep installed Git available on `PATH`. Typed `gix` reads run in process, but
exact diff output, repository mutations, hooks, filters, signing, credentials,
worktrees, recovery, and network porcelain still use the closed installed-Git
compatibility adapter. Run `git --version` to verify the prerequisite. Larch
does not expose a caller-selected Git executable or arbitrary Git arguments.

### Rust executable bootstrap

Every Rust-backed entrypoint must call
`${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh`. On first use, the shim installs the
executable that exactly matches the plugin version.
It downloads the versioned manifest, checksum file, and host archive from the
immutable `v<plugin-version>` release. It verifies release and asset
attestations, the strict manifest, SHA-256 digests, archive members, and the
staged executable's machine-readable identity before atomically installing
`${CLAUDE_PLUGIN_ROOT}/bin/larch`.

Claude Code supplies `CLAUDE_PLUGIN_ROOT` and `CLAUDE_PLUGIN_DATA` to plugin
commands. The latter holds the bounded first-use lock. A failed bootstrap keeps
an existing executable intact and prints retry guidance. Run the same command
again after fixing a missing tool, authentication problem, or interrupted
download.

The deny, advisory, maintenance, audit, Stop-boundary, and anti-read-poll hook
wrappers set `LARCH_BOOTSTRAP_NO_INSTALL=1`. They may run an already verified override or
installed executable, but they never start a download or installation from a
hook event. When no verified executable is available, `scripts/larch.sh` exits
97 and each wrapper applies its documented local allow, deny, or fixed-advisory
fallback.
Explicit `--preflight-release` and `--latest-stable-version` actions are
unaffected.

`--preflight-release`, the upgrade path's pre-install verification, adds one
check on top of that set: the `stable` branch must be at the release's tagged
projection commit. It refuses the upgrade otherwise, before any plugin state
changes, because the plugin content an install would fetch and the executable
it would run would come from two different commits. Retry after an in-flight
release finishes. First-use bootstrap does not run this check, so an install
that is deliberately on an older release keeps bootstrapping its own matching
executable after the pin advances.

Local `--plugin-dir` development never downloads into the checkout. Build and
select the executable explicitly:

```bash
cargo build --locked --release --package larch-cli
PLUGIN_DATA_PARENT="$(cd "${TMPDIR:-/tmp}" && pwd -P)"
CLAUDE_PLUGIN_ROOT="$PWD" \
CLAUDE_PLUGIN_DATA="${PLUGIN_DATA_PARENT%/}/larch-plugin-data" \
LARCH_BINARY="$PWD/target/release/larch" \
"$PWD/scripts/larch.sh" example echo "local build"
```

The GCS run-log adapter is the narrow exception to the manual build step. When
`CLAUDE_PLUGIN_ROOT` is a local `.git` checkout and `LARCH_BINARY` is unset,
the adapter runs the same locked release build before its first GCS request,
then supplies the result to `scripts/larch.sh` through a process-scoped
`LARCH_BINARY`. This lets the mandatory `run-log lifecycle-start` command
remain first on a fresh checkout. Direct `scripts/larch.sh` use still requires
the explicit build and override above.

`pwd -P` canonicalizes the staging parent because bootstrap path validation
rejects a path whose existing ancestor is a symlink, and on macOS both
`TMPDIR` (under `/var`) and the `/tmp` fallback are symlinks into `/private`.
Canonicalizing also drops the trailing slash macOS puts on `TMPDIR`; the `%/`
trim keeps the composed path `//`-free if the parent is ever `/`.

`LARCH_BINARY` must be an absolute, regular executable. Its version and target
self-check must match the active plugin and host.

To work in Claude Code with the local build, start a session with both, from
the repository you want to work on:

```bash
LARCH_BINARY=/path/to/larch/target/release/larch claude --plugin-dir /path/to/larch
```

`--plugin-dir` puts the clone in place of an installed larch in this session
alone, and every larch command there runs `LARCH_BINARY`. To see that both are in
use, type this in the session:

```text
! echo "$LARCH_BINARY"
/larch:status
```

The first line prints the build's path. Claude Code shows the path of each script
it runs for `/larch:status`: it has to lie in your clone. The version alone
proves nothing, since a build has the version of the last release. A new run of
`/implement-epic` also names the clone in its `pinned` line. Build again after
each change, and don't change the clone or the build while an epic runs from it:
the run then refuses to go on.

See the [bootstrap and atomic-installation security contract](security/supply-chain-credentials-and-services.md#bootstrap-and-atomic-installation)
for archive validation, rollback, and same-UID limitations.

### Configure Claude
Edit `~/.claude/settings.json` and add a `permissions`/`allow` section (if it does not have one yet) with this entry. NOTE: replace `<your-user-name>`!

```JSON
  "permissions": {
      "allow": [
        "Bash(/Users/<your-user-name>/.claude/plugins/cache/larch-local/larch/*/scripts/*)"
      ],
      "defaultMode": "bypassPermissions"
  }
```

`"defaultMode": "bypassPermissions"` skips permission prompts entirely, including for larch's skills. This is the simplest correct setup. Keep it in `~/.claude/settings.json`: Claude Code ignores `bypassPermissions` in a project's `.claude/settings.json` or `.claude/settings.local.json`.

If you need stricter permissions instead (no `bypassPermissions`), drop that line and add explicit `Skill(...)` entries, one per larch skill you use. A bare `Skill(larch:*)` wildcard does **not** authorize plugin skills. See [Strict-permissions consumers](configuration-and-permissions.md#strict-permissions-consumers--skill-permission-entries) for the exact copy-paste list to add alongside the `Bash` entry above.

**Remove `apiKeyHelper` from `~/.claude/settings.json`**: larch's Claude subprocesses (voters, reviewers, fixers that skills spawn) run `claude --print`, read `~/.claude/settings.json` directly, and do **not** inherit a top-level `--settings` override. A file-level `apiKeyHelper` (for example `"apiKeyHelper": "echo $ANTHROPIC_API_KEY"`) breaks that path: in subscription/OAuth mode (no `ANTHROPIC_API_KEY` in the shell env) the helper returns empty, so `apiKeyHelper failed` leads to `401 Invalid bearer token`. A non-zero helper exit does **not** fall back to OAuth either. Keep the settings file free of `apiKeyHelper`; inject it only where you want API-key billing (the `*_api` aliases above).

### Set up accounts

`/larch-accounts` in a session and `larch-accounts` in a terminal run the same procedure. Both look for the sign-ins you have, ask which accounts you use, sign you in to those that are missing, and write [the accounts file](configuration-and-permissions.md#accounts) and a `claude-<label>` command for each account. Neither asks for an API key or for a change to a file. If you have one login for each vendor and want larch to use them as they are, you can skip this.

**What you are asked.**

1. Which accounts you use, for each vendor: Private, Corporate, both, or neither for Codex and Cursor. A vendor whose command isn't installed is named: install it before you sign in to it.
2. In a session, whether to go on there or in a terminal. The next questions show the name or address of each sign-in, with its plan or team where the vendor gives one, and a session reads what it shows. In a terminal no session reads them.
3. Which account each sign-in it found belongs to. You may leave one alone or name another directory. In a terminal, a vendor with no sign-in to offer is asked about too, so that you can name its directory. A directory you assign stays where it is, and nothing in it is copied.
4. Whether to start, after a list of what is kept and how many sign-ins are needed.

**Signing in** is the same for every vendor. A private browser window opens with a profile of its own, you finish signing in there, and you confirm who signed in: Yes, Try again or Cancel. Nothing is enrolled before that. larch closes only that window and deletes its profile. Your ordinary browser and its sign-ins aren't used. On macOS, Chrome, Firefox, Edge, Brave and Chromium open by themselves. With Safari, another browser or another system, use `larch-accounts` in a terminal: it shows the link, and you open it in a new private window. A link is never shown in a session.

**Common setups.**

| You have | Do this |
| --- | --- |
| One account | Choose Private or Corporate alone for each vendor. No second account is needed. |
| Two accounts of each vendor | Choose both for each vendor. Sign-ins you already have are offered first, so only the missing ones are made. |
| A mix, such as no private Cursor | Choose only what exists. The account works without the vendor you left out, and larch reports that vendor as unavailable under it. |
| Directories of your own | Name one where a found sign-in is asked about, or start with `/larch-accounts setup` and say which directory it is. In a terminal: `larch-accounts setup --directory <vendor> <path>`. |

An ordinary Cursor sign-in is in the system's keychain, and larch never takes it from there. An account's Cursor login is a new one in a directory of its own, and the ordinary one keeps working.

**Every day.** Start `claude-private` or `claude-corporate` in place of `claude`. Each gives Claude its directory, and larch then uses the Codex and Cursor logins of the same account. Arguments are passed on. `claude` itself is unchanged. If `~/.local/bin` isn't on your `PATH`, use the whole path that the setup prints.

**An expired login.** Run `/larch-accounts`. It lists each login's state and offers to repair those that ended or end soon. A repair signs in anew in the account's own directory and takes the same user and workspace alone. Until you confirm who signed in, larch refuses that login. When Claude itself can't sign in, run `larch-accounts` in a terminal. `/status` shows a short summary and repairs nothing.

**Another user in an account's place.** That is never a repair. Run `larch-accounts replace <label> <vendor>`. The new login gets a directory of its own, and the earlier directory stays. If you cancel or the sign-in fails, the account keeps its earlier login. An epic goes on under the new login only after [`--replace-account`](configuration-and-permissions.md#accounts).

**Adding and removing.** `larch-accounts setup` adds accounts and never drops one. `larch-accounts remove <label>` takes an account out of the file and deletes its `claude-<label>` command if you haven't changed it. Directories, logins, other settings and the installation stay. Removal and replacement are refused while the loop of an `/implement-epic` run works under the account, or while an `/audit-epic-run` audit calls a reviewer under it. Other skills aren't checked, so end a review under that account first. They are refused too if the account's entry changed after you were asked.

**In your home directory**, the command `claude-<label>` of an account with its own directory doesn't start. [Why, and what to do about an install made there](#an-install-for-your-home-directory).

**After an interruption**, run the same command again. It goes on where it stopped and repeats no finished sign-in. `larch-accounts cancel` ends the operation, stops a sign-in that still runs, and writes nothing to the accounts file. A login whose repair had begun stays refused until it is repaired.

**What is shared.** Every account uses the plugins, marketplaces, plugin caches and larch's plugin data under `~/.claude/plugins`. Other marketplaces and plugins you installed are in that directory too. Sessions, settings, permissions, instructions, hooks of your own and logins stay in each account's own directory. A new Claude directory gets settings that enable larch and nothing else.

### Configure Codex
- larch's Codex launch, probe, and review-fix surfaces prefer a non-whitespace `OPENAI_API_KEY`. When it is unset, empty, or whitespace-only, they fall back to `codex login` / `~/.codex/auth.json`.
- Do not keep the old top-level `env_key = "OPENAI_API_KEY"` setup advice as your Codex path. larch strips that legacy line from copied temp configs on login fallback.

### Configure Cursor
- **Do NOT edit `~/.cursor/cli-config.json` to set model or max-mode.** Cursor manages that file itself and overwrites it on each launch, so any model / `maxMode` change you make there is reverted and silently ignored by larch. For larch's own Cursor invocations, the default model remains **`composer-2.5`** (passed via `cursor agent --model composer-2.5` from `scripts/larch.sh agent model-args`), and reviewer-panel rows use the same default resolution unless a caller supplies an explicit per-slot `cursor_model` override. **Max-mode is forced on** via the `/max-mode on. Prompt:` slash-command prefix prepended by `scripts/larch.sh agent cursor-wrap-prompt`. To override the default model, set `LARCH_CURSOR_MODEL` (or `CLAUDE_PLUGIN_OPTION_CURSOR_MODEL`) in your environment rather than touching the cli-config file.

- **GUI popup suppression (issue #5797).** larch exports `NO_OPEN_BROWSER=1` into every Cursor child's environment so `cursor agent` does not open the Cursor.app "Composer" GUI window (via a `cursor://` deeplink) during headless lanes. Auth is unaffected: larch authenticates via `CURSOR_API_KEY` / keychain, never interactive login.

- **macOS keychain auth.** If `CURSOR_API_KEY` is unset and Cursor's keychain entry is missing or stale, larch fails with a specific, actionable error instead of Cursor's cryptic `Security process exited with code: 45`. See [macOS keychain interactions](macos-keychain-interactions.md) for the full mechanism and the fix.

- **Co-installed production-guard plugins (issues #8747, #8763, and `character-tech/smarts#909`).** `smarts` versions before v2.0.3 can misclassify Cursor `Shell` commands and match the short PagerDuty marker `pd` inside `--tmpdir`. Upgrade older installs. A current classifier failure can instead return `guard is unavailable` for unrelated Claude Code `Bash` or Cursor `Shell` calls. Claude Code has no approval API, and Cursor smart-mode approval cannot override a PreToolUse `permissionDecision: deny`. See [Workflow Trust and Mutations](security/workflow-trust-and-mutations.md#co-installed-pretooluse-gates). Repair or disable a current failing guard, report the regression upstream, or run larch workflows in a session without those guards. Do not rephrase larch drivers as `gh`, curl, or wget.

### Optionally configure run-log storage

Larch keeps every run's logs on your machine, and that needs no setup. To also
copy them to a bucket, add this to your shell's startup file:

```bash
export LARCH_STORAGE_BASE_URI="s3://my-bucket"
```

Other accepted values look like `gs://my-bucket/prod/tools` and
`r2://my-bucket`. Stop before the tool name: larch derives the client
repository from local `remote.origin.url`, then writes
`<base>/larch/<client-repo>/run-logs/<skill>/<run-id>.tar.gz`. Clone and
worktree directory names do not affect that identity.

Without the variable there is no backup, and nothing to set up. If the bucket
can't be reached when a run starts, larch warns once, and the run goes on and
keeps its logs on your machine. The end of such a run prints where they are.

Up to larch 61, a repository's `tools-config.toml` could turn the backup on with
`storage_base_uri` in `[larch]`. It no longer does: set the variable on each
machine that uploads. Let running skills finish before you upgrade from an
older version: a run that started with a repository's bucket can't end under the
new one.

When storage is enabled, skill startup lists at most one object under the exact
`larch/<client-repo>/` prefix and ignores the listing output. It does not list
the bucket root or attempt a write. See
[Configuration and Permissions](configuration-and-permissions.md#run-log-object-storage)
and the [language-neutral storage contract](run-log-archive.md).

### Optionally configure where epics live

A bare epic number given to `/implement-epic` or
`/audit-epic-run` names an issue of the checkout's own GitHub repository. To point it at a
planning repository or a GitLab group instead, add a table to the same file:

```toml
[larch-epics]
epic_repo = "acme/planning"
epic_group_url = "https://gitlab.example.com/acme/tools"
```

Both keys are optional. `#<n>` resolves through `epic_repo`, `&<n>` through
`epic_group_url`, and a plain `<n>` through whichever key is set; with both
set, a plain `<n>` is refused as ambiguous. Change the table between loops,
not during one. See
[Configuration and Permissions](configuration-and-permissions.md#where-epics-live)
for the validation rules and the full resolution table.

### Validate
Run `/status` in a `claude` session. Expect a report like this:
```
larch v52.4.17
Run-log storage: accessible
┌────────┬───────┐
│  Tool  │ State │
├────────┼───────┤
│ Codex  │ ok    │
├────────┼───────┤
│ Cursor │ ok    │
└────────┴───────┘
```

Without `LARCH_STORAGE_BASE_URI`, expect `Run-log storage: disabled
(environment-unset)`: logs stay on your machine. `disabled
(storage-unreachable)` means the variable is set, but its bucket can't be
reached.

## Upgrade
Run the `/upgrade-larch` skill in your `claude` session. It verifies the exact
immutable stable release before refreshing plugin metadata. It then resolves
the new cache root from `claude plugin list --json`, installs that root's
release-matched executable, and verifies matching plugin and binary versions.
Any clone that enables larch in its `.claude/settings.json` has an install of its
own, of project or local scope. Once the install for your user is verified, the
upgrade moves those too, and reads the list again to prove it. See
[Every other install](#every-other-install).
A failure leaves the prior cache root untouched and safe for the running
session. If the executable cannot be installed after Claude has already
switched to the new version, the driver moves the active version back to the
prior one so new sessions keep a working `bin/larch`. When it reports that it
could not roll back, run the printed command from a terminal outside Claude
Code before starting new sessions; it installs the missing executable in one
shot:

```bash
CLAUDE_PLUGIN_ROOT=<new-cache-root> CLAUDE_PLUGIN_DATA=<absolute-dir> <new-cache-root>/scripts/larch.sh --version
```

One upgrade serves every account: run it from any of them, once. A second one started meanwhile waits for the first, and installs nothing again if the first installed that release. If another plugin's entry, or a project's entry of larch, changed while the install ran, a failed upgrade leaves the registry as it is, so that change isn't lost, and prints the repair command. The upgrade also has `claude-<label>` commands of an earlier larch [refuse your home directory](#an-install-for-your-home-directory). One that you changed is left alone and named.

Restart every open Claude Code session, under any account, after a successful install or marketplace repair.
The first upgrade from the old sparse GitHub marketplace registration replaces
that registration with the runtime-only remote source.

An `/implement-epic` run under way keeps the installation it started with. After
an upgrade it goes on with the old version's cache directory while that is still
there, unchanged. Otherwise it stops before doing anything and names the
installation it needs. To go on:

1. If the message asks for `approvals restore`, run that command first. It works
   with any installed larch.
2. Put the required installation back unchanged at the path the message names:
   that release's plugin files and its `bin/larch`.
3. Resume from it with `claude --plugin-dir <that path>` and the commands the
   message gives. They conclude a session still open and keep the run's
   continuation and limit.

While the required executable is replaced or missing, `scripts/larch.sh` neither
runs nor installs one for that run.

A run started by a larch that kept no installation record goes on with the
release it was started by, when the epic's cost records name it and the plugin
cache still holds it, with the executable that release published. Otherwise it resumes the same way. See
[The installation a run keeps](implement-epic.md#the-installation-a-run-keeps).

### Every other install

`/upgrade-larch`, and the local install of `/release`, list each other install with its scope, its directory, and its old and new version. That covers:

- Project and local scope, in the directory each was made for.
- The plugin registry of another account, when it has its own. It gets one when `claude` is started with `CLAUDE_CONFIG_DIR` but without the account's `claude-<label>` command. larch looks in the accounts of `larch.toml` and in the session's own `CLAUDE_CONFIG_DIR`. It can't find the registry of any other directory. It doesn't install larch's executable in that registry; a warning names the release's directory. Until it is installed, larch's hooks refuse edits and commands in sessions that use that registry. Install it in a terminal outside Claude Code, with the release directory that the warning names as `<new-cache-root>` in the command [above](#upgrade), and `plugins/data/larch-larch-local` in that account's configuration directory as `<absolute-dir>`. Check that directory first: neither it nor its `scripts`, `.claude-plugin` and `bin` may be a link, nor `scripts/larch.sh` and `.claude-plugin/plugin.json` in them, and the version in `plugin.json` must be the new one. If `bin/larch` is there as a link or as anything else than a file, move it away first.

The release that is running does the upgrade. One up to 61.3.0 moves only the install for your user, so run `/upgrade-larch` once more after it, in a new session.

What larch leaves to you ends the output as a `Warning:`, with the command to run where there is one. The install for your user is upgraded all the same. larch never does these things:

- Create the directory of an install that is gone.
- Change an install of managed scope.
- Edit a project's settings, also when they name an old marketplace URL. The section on moving from the old repository, below, says how to change it.

### An install for your home directory

In your home directory, `~/.claude/settings.json` is also the settings file of a project. When another account's session starts there, Claude Code installs larch a second time, for that "project". Permissions and plugin changes saved in such a session go to the default account's settings.

So `claude-<label>` refuses to start there when its account has its own directory. Start it in another folder; any folder below your home is fine. Nothing stops plain `claude` with `CLAUDE_CONFIG_DIR` set there, or `/cd ~` in a running session of such an account. Avoid both.

`/status` and `/upgrade-larch` name such an install. Remove it in a terminal. The second command enables larch for your user again, because the first one turns it off in the file both share:

```bash
cd ~ &&
env -u CLAUDE_CONFIG_DIR -u CLAUDE_CODE_PLUGIN_CACHE_DIR claude plugin uninstall larch@larch-local --scope project &&
env -u CLAUDE_CONFIG_DIR -u CLAUDE_CODE_PLUGIN_CACHE_DIR claude plugin enable larch@larch-local --scope user
```

For an install of local scope, or one in another account's plugin registry, the printed command differs. Use that one.

### Local patched copies

When a larch bug blocks your work, its fix is merged and no release has it yet, this machine can go on with a copy of the installed release that has the fix in it. [`/run-and-debug`](skills.md#run-and-debug) does this itself. The installed release doesn't change, and other sessions go on using it.

You need an Apple Silicon Mac, Rust, the Xcode command line tools and 4 GiB of free disk for the build. A copy takes about 130 MB, and each larch command run from it starts about 0.15 seconds later, because its executable is checked first.

**Build.** In a separate clone of `zhupanator/larch`, not of a fork, check out the installed release's tag and adapt each merged fix to it. Every commit needs both lines below in its message. `-x` writes the second. Leave `plugin/` unchanged, because the build generates it. For a later fix, start from the source of the earlier copy, and name every fix the new copy holds.

```text
Regression-test: <what to run>
(cherry picked from commit <merged commit>)
```

```bash
git fetch origin --tags
git checkout --detach v<installed version>
git cherry-pick -x <merged commit>
git commit --amend
"$CLAUDE_PLUGIN_ROOT/scripts/larch.sh" patch build --source "$PWD" --fix <merged commit>
```

`CLAUDE_PLUGIN_ROOT` is the installed release's directory. The build compiles larch from scratch, which takes several minutes. It asks GitHub whether each fix is on larch's default branch. It refuses a source with uncommitted files, another base, or a commit that no `--fix` explains. It never replaces a copy: when a damaged one was made from the same source, it names that copy for you to remove first. A refused or failed build leaves no copy. It ends by printing the copy's `folder`, below `patches/` in larch's state directory: `$XDG_STATE_HOME/larch`, or `~/.local/state/larch`.

**Use.** `patch use <folder>` checks every file of the copy. It then prints the exact start of each larch command (`run`) and the changed files to read (`read`), what a session loads only at its start (`loaded-at-start`), and the command that starts a session on the copy (`restart`).

**Restart.** Claude Code loads hooks, agents and the skill list only at its start. Restart when `patch use` prints a `loaded-at-start` line, and also when a fix repairs what a hook does. That code is in larch's executable, so no such line shows it. End the session and start the new one with the `restart` command:

```bash
claude --plugin-dir <folder>
```

Check with `/status` that the session runs the copy.

**Leave.** Start Claude Code without `--plugin-dir`, or call the installed release's `scripts/larch.sh` again. After an upgrade, `/upgrade-larch` and `/status` list the copies. `included` means that the release has the fix. For `unknown`, run the regression test named there on the new release first. larch never removes a copy. Delete its `patch-<id>` directory yourself once no session or run uses it.

**Move an epic run.** An `/implement-epic` run keeps the installation it started with. When a larch bug stopped it `blocked`, `patch use <folder> --epic <full reference>` prepares its move to a copy and prints the command to restart with. `patch use --undo --epic <full reference>` cancels the move, or takes the run back later. Repeated, it prints that way back again. [The installation a run keeps](implement-epic.md#the-installation-a-run-keeps) has the conditions and the recovery. A new run never selects a copy by itself. See the [security contract of a copy](security/supply-chain-credentials-and-services.md#local-patched-copies).

### Moving from zhupanov/larch

larch moved from `zhupanov/larch` to `zhupanator/larch` after release 61.2.0. An
installation of 61.2.0 or earlier trusts only the old name, so its
`/upgrade-larch` refuses every later release. It says `stable release preflight
failed` and changes nothing. The installation itself goes on working.

Move it once, when a release of the new repository can be installed. This prints
`ready` then:

```bash
repo=https://github.com/zhupanator/larch.git
tag=$(gh api repos/zhupanator/larch/releases/latest --jq .tag_name)
stable=$(git ls-remote "$repo" refs/heads/stable | cut -f1)
if [ -n "$stable" ] && [ "$tag" != v61.2.0 ] && [ "$(git ls-remote "$repo" "refs/tags/$tag" | cut -f1)" = "$stable" ]; then echo ready; else echo "not yet"; fi
```

Until then keep the installation as it is: don't uninstall it and don't delete
its cached version. GitHub no longer gives out the attestations of 61.2.0 and
earlier releases for the moved repository, so their executable can't be
installed again.

**For your user.** Run this in a terminal, outside Claude Code. It points your
marketplace registration at the new name and installs the plugin files of the
latest release. Settings, saved options and the entries of your projects stay:

```bash
(
  set -e
  unset CLAUDE_CONFIG_DIR
  export CLAUDE_CODE_PLUGIN_CACHE_DIR="$HOME/.claude/plugins"
  cd "$HOME"
  settings="$HOME/.claude/settings.json"
  old=https://raw.githubusercontent.com/zhupanov/larch/main/.claude-plugin/marketplace.json
  new=https://raw.githubusercontent.com/zhupanator/larch/main/.claude-plugin/marketplace.json
  moved=$(jq --arg old "$old" --arg new "$new" '(.extraKnownMarketplaces["larch-local"].source | select(.url == $old) | .url) |= $new' "$settings")
  printf '%s\n' "$moved" > "$settings"
  claude plugin marketplace add "$new"
  claude plugin update larch@larch-local
)
```

Then run the procedure under [Install](#install) again. It installs and verifies
the release's executable, which trusts the new name. Restart every open Claude
Code session and check the version with `/status`. Later upgrades use
`/upgrade-larch` as usual. If the last step fails, new sessions refuse edits
until it succeeds, so run it again.

**For a project.** A project that enables larch in its own settings keeps an
entry of its own at the version it has. Move your user first, which also
installs the executable. Then, in the project's directory:

1. If its `.claude/settings.json` has `larch-local` under
   `extraKnownMarketplaces`, change `zhupanov` to `zhupanator` in that URL, and
   run `claude plugin marketplace add https://raw.githubusercontent.com/zhupanator/larch/main/.claude-plugin/marketplace.json --scope project`.
2. Run `claude plugin update larch@larch-local --scope project`.

An `/implement-epic` run under way keeps the installation it started with, so
leave that cached version in place until the run ends.

### Moving from character-ai/larch

An installation from `character-ai/larch` still checks that repository for
releases. Move the user-scope marketplace registration once from a terminal
outside Claude Code, once the check under
[Moving from zhupanov/larch](#moving-from-zhupanovlarch) prints `ready`. This
also deletes larch's saved plugin options:

```bash
claude plugin marketplace remove larch-local --scope user
claude plugin marketplace add https://raw.githubusercontent.com/zhupanator/larch/main/.claude-plugin/marketplace.json --scope user
claude plugin install larch@larch-local --scope user
```

Then run the procedure under [Install](#install) again, which installs and
verifies the executable. Restart Claude Code, and run `/status` to verify the
installed version. The marketplace URL in a project's settings remains under that
project's control; change it separately when ready.
Subsequent upgrades use `/upgrade-larch` as usual.

### Repairing stale marketplace metadata

If `/upgrade-larch` is unavailable or a plain `claude plugin install
larch@larch-local` keeps installing an older version, the cached marketplace
registration is stale. `claude plugin install` reuses that cache, so refresh
the marketplace first, then reinstall:

```bash
claude plugin marketplace update larch-local
claude plugin uninstall larch@larch-local
claude plugin install larch@larch-local
```

`claude plugin marketplace update larch-local` is the step that pulls the
latest release. Restart `claude` afterward.

See the [upgrade and rollback security contract](security/supply-chain-credentials-and-services.md#upgrade-and-rollback-boundaries)
for verification and cache-ownership guarantees.

## Uninstalling

Remove the plugin and its cached versions:

```bash
claude plugin uninstall larch@larch-local
rm -rf ~/.claude/plugins/cache/larch-local/larch
```

The commands that `/larch-accounts` wrote are in `~/.local/bin`: remove the accounts with `larch-accounts remove <label>` before you uninstall, then delete `~/.local/bin/larch-accounts`. Your vendor logins stay.

The `rm` deletes only larch's cached version directories under the `larch-local`
marketplace and touches nothing else in the cache. `claude plugin uninstall`
alone leaves those versions, so a later install reuses a cached version instead
of the latest. To reinstall the latest afterward, refresh the marketplace
(`claude plugin marketplace update larch-local`), then install again.
