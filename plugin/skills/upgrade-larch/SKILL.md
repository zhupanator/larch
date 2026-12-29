---

# larch-run-lifecycle: shared-v1 skill=upgrade-larch
name: upgrade-larch
description: "Use when upgrading larch to the latest stable plugin and matching verified executable."
allowed-tools: Bash
---

**MANDATORY: Follow the complete shared lifecycle contract in `${CLAUDE_PLUGIN_ROOT}/skills/shared/run-lifecycle.md` with declared skill `upgrade-larch`.**

**MANDATORY: READ ENTIRE FILE before composing user-facing prose: `${CLAUDE_PLUGIN_ROOT}/skills/shared/readability-style.md`.**

Upgrade the larch plugin to the latest stable version. This skill is for the runtime-only remote marketplace install documented in `docs/installation-and-setup.md`. Contributors using a local checkout (`claude --plugin-dir .`) should `git pull` instead.

## Flags

- `--run-id <ID>`: Details live in `${CLAUDE_PLUGIN_ROOT}/skills/shared/run-id-flag.md`.

## Steps

1. Run the upgrade script:

```bash
"${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh" upgrade-larch run
```

2. Verify the script exited successfully with no recovery banner. If it printed `Binary verification passed. No upgrade needed.`, report that the current plugin and executable match, so no restart is required. If it printed `LARCH_MARKETPLACE_RECONCILED=true`, report the runtime-only marketplace migration. Otherwise, confirm the `Installed larch plugin version (user scope):` line matches the preflighted version. The `claude plugin list` block under it may also show project-scope rows that other clones pinned to older versions; that is expected and not a mismatch. Tell the user to restart every open Claude Code session, under any account, after an install or marketplace migration. The one installation serves every account, so the upgrade isn't repeated under another one, and the `claude-<label>` and `larch-accounts` launchers need no change. A running `/implement-epic` run keeps the release it started with.

The command waits while another session upgrades larch, and says so. If it then prints `Nothing was installed again.`, that upgrade did the work: report the version and the restart as after an install.

If the driver stopped because the marketplace-pinned `stable` branch is not at the release's tagged commit, report that no plugin state changed and that a release is likely still in flight. Tell the user to retry once it finishes.

If the driver printed `Rolled the active larch plugin root back to`, report that new sessions stay on that prior version and tell the user to retry. It refuses the rollback when it would discard a change of another plugin or of a project's larch entry. If it printed a repair command instead, relay that command verbatim and tell the user to run it from a terminal outside Claude Code before starting new sessions.

3. After a successful run, name the local patched copies this machine keeps:

```bash
"${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh" patch list --release "<installed version>"
```

If it prints nothing, say nothing. Otherwise report each `patch` and its `fix` rows. `included` means the release's history has the fix. For `unknown`, name the regression test in the row, to run on the new release before leaving the copy. Report an `unusable` copy with its reason. Never remove a copy or switch a session.

See the Rust `upgrade-larch` command for the driver contract and failure recovery. `/release` Step 7 runs both `upgrade-larch release-step7-root` and `upgrade-larch run` from the release working tree.

Edit-in-sync: marketplace-source changes also touch `.claude-plugin/marketplace.json`, the Rust `upgrade-larch` command, `.claude/skills/release/SKILL.md`, `docs/installation-and-setup.md`, `docs/skills.md`, and `docs/security/supply-chain-credentials-and-services.md`.
