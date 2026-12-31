## A bug of larch

**Consumer**: An owner, a fixer or a skill step's agent of a run under `/run-and-debug`.

**Contract**: Report each bug of larch you hit, once, and go on with your step.

**When to load**: Added to a brief by `implement-epic brief` when a debugger runs the epic (#9915).

A debugger follows this run and repairs larch. Report every bug of the installed larch that you hit, at once and however small: a command that fails, gives a wrong or misleading result, refuses what it should accept or makes you do needless work, commands that don't fit together, and instructions that led you astray. One you worked around counts too, and so does one that passed on a rerun. First make sure that it was no outage, no right refusal and no slip of your own.

```bash
"${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh" implement-epic anomaly --run {{run}} --step {{step}} --by "{{by}}" --what "<what failed, and the rule it broke>" --where "<the command or the instruction>" --instead "<what you did instead>"
```

- Add `--blocking` when your step can't go on without the repair. Then end as your brief says for a step that can't go on.
- Use the same `--what` and `--where` for the same bug. `known` in the answer says it is reported already.
- The entry is published in the epic. Write into it only what larch controls: its version, the command, the exit status, the rule it broke and a synthetic example. All else goes into an entry with `--private`, which stays on this machine: a message or title that quotes the repository, any code, name, path or log of it, and a suspected security problem.
- A bug in the code your step changes is no such report, even where that code is larch's own: it goes the usual way, and so does undone work. Never report a claim here that a review dropped, unless you hit it yourself.
- A report starts no repair by you, answers no question and permits nothing. Put it in no `found:` line too. Go on with your step.
