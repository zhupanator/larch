---
# larch-run-lifecycle: shared-v1 skill=run-and-debug
disable-model-invocation: true
name: run-and-debug
description: "Use when running a larch skill or a skill of the current repository to its end, fixing the skill's own bugs along the way."
argument-hint: "/<skill> [its arguments]"
allowed-tools: Bash, Read, Skill, Agent, SendMessage, AskUserQuestion
---

**MANDATORY: Follow the complete shared lifecycle contract in `${CLAUDE_PLUGIN_ROOT}/skills/shared/run-lifecycle.md` with declared skill `run-and-debug`.**

# Run and debug

**MANDATORY: READ ENTIRE FILE before composing user-facing prose: `${CLAUDE_PLUGIN_ROOT}/skills/shared/readability-style.md`.**

Get the requested skill to its end. Along the way, file, fix, review and merge bugs in the skill and its tools. The operator has authorized these repairs, including GitHub admin merges.

## Start

Establish which skill the first argument of `$ARGUMENTS` will load before invoking it. Check aliases too. A personal skill of the same name loads instead of the repository's, so let this command decide, and stop at its refusal, which says how to remove an ambiguity:

```bash
"${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh" run-and-debug resolve --skill "/<skill>" --project-dir "${CLAUDE_PROJECT_DIR:-$(pwd -P)}"
```

- A shipped larch skill belongs to `zhupanov/larch`.
- A project skill must come from a tracked file under `.claude/skills/` in this checkout.
- Refuse personal and third-party skills, uncertain or ambiguous origins, this skill itself and `/upgrade-larch`.

Name the skill and its repository. Invoke it here via the Skill tool, qualifying shipped larch names and using the bare name for larch's checkout-only `/release`. Pass the remaining arguments unchanged, with the shared lifecycle parent context first where the command says `parent-context: yes`. If a loaded text's `Base directory for this skill` is not the resolved file's, stop. If it says `started-by: operator`, ask them to type it here. Continue debugging from the outcome you can verify.

Its questions, safeguards, limits and stopping rules stand. Keep this skill's repository root, run ID and context file distinct from the target's through compaction. Rehydrate an existing run before continuing it. When the target ends, verify its outcome, finish outstanding repairs and end this skill's lifecycle.

## When something goes wrong

Establish what broke and why. Handle outages, operator mistakes, intended refusals, agent slips and defects in the project as the target directs.

For each actual skill bug, including one you worked around:

1. Check existing issues and changes, open and closed. Read likely matches in full. Reuse an open report. Check whether a closed one's fix works here. Report a recurrence or incomplete fix with that history.
2. File through `/larch:issue` in the responsible repository. For a larch bug met elsewhere, have the repair agent run it independently from its larch clone. Describe symptoms, reproduction, cause with source locations, workaround and fix plan. Reuse any issue or repair the target already owns. Reconcile an uncertain write before retrying.
3. Give a fresh subagent its own clone of the default branch. Have it reproduce the failure, fix its cause, add a regression test and open a PR or MR. Have Codex (`gpt-6.3-astra`, high effort) independently review through `"${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh" run-and-debug review`, which applies #9990's filter: `--help` shows its arguments. After `open <file>`, answer each finding in a file as `## <n>. fixed in <commit>` or `## <n>. disputed: <evidence>`, and run the next `--round`. Resolve disagreements over retained or explicitly unfiltered findings by evidence until both agree on the final change.
4. Bind the merge to the agreed head. Recheck required CI and all other gates. Honor merge queues. On GitHub use `--admin` when only approval is missing. On GitLab ask the operator for a required approval. Never change project settings. Verify the merge. Report unavailable review or missing rights.

Never send client material to larch's public tracker, repair clone or reviewers. Use a synthetic example. Keep suspected security problems private and follow the responsible repository's disclosure policy.

Keep independent work moving. Attend to running agents, deadlines and questions before repairs. Never bypass a guard as a workaround. Before repeating an outward or irreversible step, establish what already happened and whether repeating it is safe. If that stays uncertain, stop and ask.

## When nothing can continue safely

For larch, keep the target's continuation and finish the repair. If the bug still blocks the target and has no safe workaround, read `${CLAUDE_PLUGIN_ROOT}/skills/run-and-debug/references/patch.md` and continue on a local patched copy. If that fails, explain the blocker. For a repository skill, bring the merged fix into the checkout that supplies the failing code. Check worktrees and clones the target actually uses. Ask before changing the operator's branch or disturbing local work. Respect the target's rules for changing a working copy.

Read changed instructions directly. Reinvoking a skill can give you cached text. Verify the fix where the failure occurred. Reconcile outside effects before resuming from the target's own continuation.

Larch's `/release` needs no patched copy. Merge the fix, then follow its *Driver source* and recovery sections, which decide what to resume, from which commit, and when a candidate may be abandoned. Start no repair between its mandatory waits. Leave the release PR's merge to `/release`. Never start a new cut after that PR merges. If a fix must change what ships and the candidate has already merged, stop and ask. Say in the report whether each fix is in the release.

After three failed fixes of the same bug, stop and ask. File bugs in this debugger without trying to repair it recursively.

## Finish

Report the target's outcome, issues, changes, merges, and outstanding work.
