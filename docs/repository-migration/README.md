# GitHub repository migration

The migration from `character-ai/larch` to `zhupanov/larch` is tracked in
[umbrella #1](https://github.com/zhupanov/larch/issues/1). The existing fork,
planning issues, and Git history are retained. Historical PRs become attributed,
closed copies without merging their code. Source PR 9076 is recreated as an
open destination PR only after the other migration leaves finish.

[github-migration.patch](github-migration.patch) contains the reviewed adaptation
of [NicholasBoll/github-migration](https://github.com/NicholasBoll/github-migration)
at commit `241c203953fb516609b16f454098daa1b48d7d73`.
[tooling.json](tooling.json) records the patch digest and retained adaptation
commit. [configuration-dispositions.json](configuration-dispositions.json)
records the reviewed settings plan, including personal-account differences.
Its dispositions describe intended settings; issue #2 records application and
normal-CI verification.

The patch includes the inventory and replay commands, resume ledger, independent
history audit, reference repair, native relationship restoration, and focused
tests. It also includes `LARCH_MIGRATION.md`, the operator runbook. Keep the
operator checkout and raw data outside the shipped plugin tree:

```sh
MIGRATION_ROOT=$(mktemp -d "${TMPDIR:-/tmp}/larch-github-migration.XXXXXX")
git clone https://github.com/NicholasBoll/github-migration.git \
  "$MIGRATION_ROOT/github-migration"
git -C "$MIGRATION_ROOT/github-migration" checkout \
  241c203953fb516609b16f454098daa1b48d7d73
git -C "$MIGRATION_ROOT/github-migration" apply \
  "$PWD/docs/repository-migration/github-migration.patch"
npm --prefix "$MIGRATION_ROOT/github-migration" ci \
  --ignore-scripts --no-audit --no-fund
```

Restore the owner-held baseline, source export, checkpoints, and verified
rehearsal reports before resuming a stage. Credentials come from authenticated
GitHub CLI state or the documented token environment variables. No credential
values belong in these committed artifacts.

Actions remains disabled through historical replay, reference repair, archive
verification, and synthetic-ref cleanup. Configuration replay checks the exact
audited archive and completed leaves #4 and #5 before restoring Actions. The
personal repository uses required checks, up-to-date branches, and protected
squash merges. It has no organization merge queue.

The release policy copies only the latest upstream release as an attributed
baseline, then publishes a new destination-built release through the checked-in
release procedure. The copied assets retain upstream build provenance. Install
or upgrade from the subsequent destination-built release, whose attestations
name `zhupanov/larch`.

Raw GitHub exports, historical review context, source Git objects, mapping
checkpoints, and detailed access inventories remain in owner-controlled private
storage. The retained archive has bidirectional object and relationship indexes,
per-record coverage, and checksums. Its retention report records the private
object location and a verified download. This public directory contains the
operator code and sanitized configuration decisions.

Before cutover, reconcile a fresh source watermark and complete clean installation,
upgrade, contributor, maintainer, and recovery checks. Issue and PR mutations use
direct GitHub CLI or API operations for this migration. Source archive, rename,
deletion, or other source mutations need separate authorization.

Use the [recovery procedure](recovery.md) for interrupted stages, configuration
or release failures, and the final open-PR handoff.

## The move to zhupanator/larch

After release 61.2.0 GitHub transferred `zhupanov/larch` to the organization
`zhupanator`. Issues, history, releases and `stable` moved with it. Signed
provenance didn't: every attestation up to 61.2.0 names `zhupanov/larch` or, for
the oldest releases, `character-ai/larch`. GitHub no longer serves those of
`zhupanov/larch` for the moved repository. The release policy trusts
`zhupanator/larch` alone. Users follow [Moving from
zhupanov/larch](../installation-and-setup.md#moving-from-zhupanovlarch).

### The first release from the new repository

`/release` builds its driver from the checkout, so the installed release can be
an old one. Before `/release`, in the checkout:

1. Point `origin` at the new name. `release prepare` refuses or can't read the
   old one:

   ```bash
   git remote set-url origin git@github.com:zhupanator/larch.git
   git fetch origin && git checkout main && git merge --ff-only origin/main
   ```

2. Run the user's block of the move now, without the check for a release and
   without its last command, `claude plugin update`. The registration then
   already has the new name, so Step 7 is an ordinary upgrade with its rollback.
   Without this, Step 7 removes the registration and adds it again, which also
   drops larch's saved plugin options and the entries of projects. `claude
   plugin marketplace list` must show the new URL.

Then run `/release`. These things show only now, in this order:

- Step 5, `release-assets`: the workflow verifies the new repository's first
  build attestations before it uploads the assets.
- Step 6, `release-finish`: the driver verifies GitHub's first release
  attestation of the new repository, after publication and before Latest and
  `stable` move.
- Step 7: the checkout's bootstrap verifies the release through `gh`, and the
  new plugin root installs its executable.

If verification fails in Step 5, nobody can see the version. The workflow runs
the source of the tag, so a corrected driver isn't enough. Fix the policy in a
pull request and merge it. Roll the draft back as the
[runbook](../../.claude/skills/release/references/first-projection-release-runbook.md#rollback-before-publication)
says. Then run the `## Driver source` fence with the merge commit of the fix as
`DRIVER_SOURCE`. Reconciliation leaves the fix out, so add it to `notes.md`
yourself and run the redaction fence of Step 3 again. Resume Step 5 from its
stage fence with the same version. As `PR_NUMBER` give the pull request of the
fix, there and in all later commands: its merge commit has the same version and
holds the fix.

If verification fails in Step 6, first ask whether the release is still a draft
(`gh release view "v${NEW_VERSION}" --repo "$REPO" --json isDraft`). A draft goes
the way of Step 5. A published release can't be staged again, but Latest and
`stable` still name the previous one, so no installation gets it. Merge the fix,
use that commit as `DRIVER_SOURCE`, and repeat Step 6 with the same version, pull
request and source commit. Never promote by hand.

After the release, add its genuine bundles to the attestation fixtures.
