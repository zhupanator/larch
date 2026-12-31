# What the repository demands before a push

**Consumer**: `/implement` Step 8+ orchestrator.
**Contract**: the main agent writes `$IMPLEMENT_TMPDIR/demanded.json` once, and `demanded-merge.json` beside it if needed. `ship pre-driver` and `ship pr` read them. `ship pr` runs the checks of the first before its pushes and those of the second before the merge. Nothing else holds a push.
**When to load**: on `NEXT_ACTION=demanded-list`, from `ship pre-driver` or `ship route-exit`.

Read the repository's own instructions: `AGENTS.md`, `CLAUDE.md`, `CONTRIBUTING.md`, and the files they send a contributor to for checks. Ask no question about them, and take no demand from anywhere else, such as your own or the operator's global instructions. Write the list:

```json
{"read": ["AGENTS.md", "docs/dev.md"], "checks": [{"rule": "docs/dev.md:12", "words": ["pytest", "-m", "not slow"], "directory": "api"}]}
```

- `read` names every file you read for it.
- `checks` holds what they demand before a push, for a change like this one, and nothing else. Where they demand nothing then, it is empty, and the push goes out at once.
- A check that they demand or name for any other moment goes to `$IMPLEMENT_TMPDIR/demanded-merge.json`, in the same form, when CI, by its configuration, doesn't run it on a pull request: nothing else would judge it. What CI runs stays out. Without such a check write no second file.
- `rule` is the file and the line of the default branch's version, not of this branch's. The words have to stand there as a command of their own, alone in a code span or on the line.
- `words` are split as a shell would. `CI=1 npm test` is `env CI=1 npm test`. `cd api && pytest` is `pytest` with `"directory": "api"`; leave `directory` out for the top.
- larch starts no shell, and `make` only at the top and with targets alone. So a command with a pipe, a pattern or a variable, or `make` in a subdirectory, can't be in `demanded.json`. Name it in `$IMPLEMENT_TMPDIR/demanded-by-hand.txt` instead, one a line. Before Step 8 run these yourself in the worktree on the committed change, repair what they find, and once all pass write the commit's full id to `demanded-by-hand.passed` beside it. The driver pushes no other commit, and asks again after a repair or a rebase. In `demanded-merge.json` leave it in: the driver names it in `DETAIL` when the merge is due. Only then run it yourself, repair what it finds, and take it out; after a later repair put it back.

`DETAIL` in the action's output or in `.ship-route-exit-handoff.env` says what is missing or refused. After a rebase that is often a rule's line, which has moved. Correct the list, or do as above with what larch can't start. Then run `ship pre-driver` again or relaunch Step 8, whichever gave the action. After the third refusal in a row, take the `stall` branch of that caller.
