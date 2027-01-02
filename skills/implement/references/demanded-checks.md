# What the repository demands before a push

**Consumer**: `/implement` Step 8+ orchestrator.
**Contract**: the main agent writes `$IMPLEMENT_TMPDIR/demanded.json`, and `demanded-merge.json` beside it if needed. `ship pre-driver` and `ship pr` read them. `ship pr` runs the checks of the first before its pushes and those of the second before the merge, or before it ends without one. Nothing else holds a push.
**When to load**: on `NEXT_ACTION=demanded-list`, from `ship pre-driver` or `ship route-exit`.

Read the repository's own instructions: `AGENTS.md`, `CLAUDE.md`, `CONTRIBUTING.md`, and the files they send a contributor to for checks. Ask no question about them, and take no demand from anywhere else, such as your own or the operator's global instructions. Write the list:

```json
{"read": ["AGENTS.md", "docs/dev.md"], "checks": [{"rule": "docs/dev.md:12", "words": ["pytest", "-m", "not slow"], "directory": "api"}]}
```

- `read` names every file you read for it.
- `checks` holds what they demand before a push, for a change like this one, and nothing else. Where they demand nothing then, it is empty.
- A check that they demand or name for any other moment goes to `$IMPLEMENT_TMPDIR/demanded-merge.json`, in the same form, when CI, by its configuration, doesn't run it on a pull request: nothing else would judge it. What CI runs stays out.
- `rule` is the file and the line of the default branch's version. The words have to stand there as a command of their own, alone in a code span or line.
- `words` are split as a shell would. `CI=1 npm test` is `env CI=1 npm test`. `cd api && pytest` is `pytest` with `"directory": "api"`; leave `directory` out for the top.
- larch starts no shell, and `make` only at the top and with targets alone. So a command with a pipe, a pattern or a variable, or `make` in a subdirectory, can't be in either list. Name it, one a line, in `$IMPLEMENT_TMPDIR/demanded-by-hand.txt` when it is due before a push, and in `demanded-merge-by-hand.txt` when it is due before the merge. Run it yourself in the worktree on the committed change: the first before Step 8, the second when `DETAIL` asks for it. When it fails, save its output, have that repaired as `demanded-fix` in `ship-pr-exit-matrix.md` says, and run it again. Then write `demanded-by-hand.passed` or `demanded-merge-by-hand.passed`: the commit's full id on the first line, then each check that passed on it, as its list has it. The driver pushes or merges that commit alone. After a repair or a rebase, and for a check that you add, it asks again.

`DETAIL` in the action's output or in `.ship-route-exit-handoff.env` says what is missing or refused. After a rebase that is often a rule's line, which moved. Correct the list, or do as above with what larch can't start. When the lists are due again, larch has set them aside as `*-before.*`: read the instructions again and write each anew. Then run `ship pre-driver` again or relaunch Step 8, whichever gave the action. Refusals that don't stop end in `stall`.
