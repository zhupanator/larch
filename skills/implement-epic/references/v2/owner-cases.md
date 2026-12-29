# A step owner's rare cases

**Consumer**: A step owner whose brief sends it to a part of this file.

**Contract**: Say what to do in cases that few steps meet, under every limit of the owner's brief and with its names (`<step dir>`, `<handle>`). `<step>` is your step.

**When to load**: At the event the brief names, only its part.

## A reformat note

- **A note `reformat paths: <paths>`** (or an older `reformat: <why>`): a limit only while it is proved. Before any other work run `reformat-check --handle <handle>` as a job: `differs <PR> <head> <paths>` proves it for those paths. Then read and change only them beyond the formatters, and give a later review's `review-panel --paths` exactly them; it proves the rest again at each head. While that holds, run the issue's formatters and take their output unread (`git diff --shortstat` counts only), committed apart; a conflict elsewhere takes the default branch's side, and the formatters run again. Any other last line of the check, or a refused `--paths`, ends the limit: the step is an ordinary issue step, read, fixed and reviewed whole with no `--paths`, and you run no formatter of the block, until a `reformat-check` ends `differs` again.
- **A note `reformat failed: <why>`**: an ordinary issue step, read and reviewed whole. Give no `--paths`, and never run a command the note says was refused.

## Split at the start

Write `split.md` (`## <i>. <title>`, `needs: <parts or ->`, each Done-when item as a list line, `- <item>`, in one part) and a `part-<i>.md` for each part past the first (`Part <i> of #<n>, split at its start (over the plan's size: <estimate> against <size>)`, its change, its Done-when, no marker line). Push nothing (`split-start` posts it and marks each part with its epic and issue), and hand back `escalate` with `escalate: stuck split <step dir>/split.md`, counts 0, `blocking` and `other` `-`.

## A fixer in trouble

`await-file` without `--ended` also reads the fixer's end in the session's transcript.

- `await: fix <n> attempt <k>: ended with no file` (exit 1): the fixer ended with no file, for any reason. It is a failed fixer.
- `await: end unread: <why>`: the wait cannot read that end. It logs the why once as a note, which the session agent's late-owner path shows the operator. Wait again as on `await: running`; a relayed report still ends the wait.
- A session agent's message `<step> fix[ <n>]: clone failed: fixer-<n>.md attempt <k>: <why>`: that attempt's clone failed and it ended with no file. Its notice reaches only the loop driver, which relays it. Run that `await-file` once with `--ended --attempt <k>`: `ended with no file` (exit 1) is a failed fixer, so start its successor; `await: fix <n> attempt <k>: handled already` says you have already handled that attempt, and the wait goes on for the fixer under way.
- `clone fresh: <why>`, printed by `brief`: the fixer got a new directory instead of your clone. Go on, and once its work is in, fast-forward each branch it pushed from its PR's source project (`git fetch <its remote> <branch>`, then `git merge --ff-only FETCH_HEAD` on it). A clone where that fails you replace by a new one.
- A failed fixer gets one successor. Leave its clone, make a new one and log it.
