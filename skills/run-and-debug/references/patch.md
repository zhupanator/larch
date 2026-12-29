# A local patched copy of larch

**Consumer**: `/run-and-debug`, when nothing can continue safely without a fix to larch.

**Contract**: Build a runnable copy of the installed release with the merged fix in it, go on with it, and go back. The installed release is never changed.

**When to load**: Only for a larch bug that blocks the target and has no safe workaround.

## Before

1. Merge the fix first. Then settle every agent and background job of the target, and keep its continuation.
2. An `/implement-epic` run keeps the installation it started with, until you move it as *Move an epic run* says. Its session must have stopped `blocked`, with its continuation on the epic.

## Build

1. In a clone of its own, check out the installed release's tag, `v<version>`. That is its projection commit. `origin` must be `zhupanator/larch` itself, never a fork. Fetch it.
2. Have a repair agent adapt each fix there with `git cherry-pick -x <merged commit>`, and nothing else. Leave `plugin/` as the release has it: the build generates it. Include every earlier fix the current copy has and still needs. Each local commit keeps its line `(cherry picked from commit <merged commit>)`. Each fix also needs a line `Regression-test: <what to run>` in one of its commits.
3. Have it run those tests. Where the adaptation differs in substance from the merged change, get Codex's independent agreement as for a repair.
4. Build as a background job, and wait for it as `${CLAUDE_PLUGIN_ROOT}/skills/shared/bgjob-wait.md` says. It compiles larch from scratch:

```bash
LARCH_CLAUDE_PID="$PPID" "${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh" bgjob start --step patch-build --tmpdir "<session directory>" --clone-path "<clone>" --budget-s 7200 -- "${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh" patch build --source "<clone>" --fix "<merged commit>"
```

Give `--fix` once for each fix. The job's output names the copy's `folder`. A refusal leaves no folder. When it names an unusable copy, ask the operator to remove that one. If the build can't be made, keep the continuation and explain what remains.

## Use

```bash
"${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh" patch use "<folder>"
```

- `run` is the exact start of every larch command from now on. Use it in place of the installed launcher, and in what you tell agents.
- `read` names changed text. Read those files directly: invoking a skill again can give the old text.
- `loaded-at-start` names what Claude Code loads only at its start.
- `restart` is the command that starts a session on the copy. The copy needs it when a `loaded-at-start` line is printed, and also when a fix repairs what a hook does: a hook's code is in the executable, so no such line shows it. Then give the operator the continuation and that command, and stop. In the new session, verify which skill text, hooks and agents loaded before resuming. Until a restart, hooks keep running the installed release.

Verify the failing case with the copy where that is safe. Reconcile outside effects before retrying anything. Then resume from the target's continuation. If loading or resuming fails, keep the continuation and explain what remains.

## Move an epic run

Use this only for a run that a larch bug stopped, once the copy is built. It replaces the plain `patch use` for that epic:

```bash
"${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh" patch use "<folder>" --epic "<full reference>"
```

- It refuses while an agent or a job of the run works, an answer is pending, an approval restoration is outstanding, or the epic lacks the continuation. Do what the refusal says, and never work around it. Run it under the Claude account the stopped session ran under.
- On success the move is prepared. `restart` and the epic's full reference start the next session, with what is left of `--limit`. When none is left, or larch can't tell, ask the operator for a new `--limit`.
- Until that session starts, every other command of the epic is refused. After it, so are those of the run before. `stop-jobs`, `loop-hold` and `approvals restore` always work.
- If anything was interrupted, give the same command again.
- `patch use --undo --epic "<full reference>"` cancels a move that no session has taken yet. After progress on the copy it moves the run back, under the same conditions, and keeps the progress. Given again, it prints that move back again. To cancel a prepared move back, give `patch use "<folder>" --epic "<full reference>"` with the copy's folder.
- When a refusal says that the moved run's ledger is lost for good, ask the operator to type `give up the moved run of <full reference>` as a whole message, with nothing else in it. Then run `patch use --give-up --epic "<full reference>" --words '<that whole message>'`. Never write those words yourself.

## Go back

Use the installed release's launcher again, or start Claude Code without `--plugin-dir`. Before leaving a copy for a later release, run `patch list --release <version>`: `included` means that release's history has the fix. For `unknown`, first run the regression test it names on that release.

Never remove a copy yourself. Name its folder in the report, and remove it only on the operator's word, once no session, job or epic run uses it.

Report the active copy's identifier, its base version, its fixes, and how to undo it.
