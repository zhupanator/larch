# A debugged run of protocol 3

**Consumer**: The session agent of a protocol-3 session that `/run-and-debug` runs.

**Contract**: Each bug of larch reaches the debugger once, and the epic goes on meanwhile.

**When to load**: When `start-run` names this file, before anything else (#10663).

The loop driver of this run is a debugger: it files and repairs larch's bugs while you work. You file none and repair none, and add no step for one, even in an epic about larch.

- **`action send notice:<entry>`**: send the text in `say` as it stands, and nothing else, to the `agent` by SendMessage. Then run the `then` line, or the `or` line when the call failed. Wait for no answer, and send nothing again by yourself: `session` tells what is due, and the hand-back has what is open.
- **A bug that you hit yourself**, however small and worked around too: `anomaly --handle <handle> --by "session <n>" --what <what failed> --where <command> --instead <what you did>`, with `--step <step>` where a step met it, and `--blocking` when something can't go on without the repair. One that comes to block later is logged again, in the same words and with `--blocking`. So is a `larch-bug:` or `larch-bug-private:` line that an agent answers you with. `--private` keeps back a suspected security problem, and all that larch doesn't control. An `anomaly` without `--by` is an outage or an agent's slip. It is published, and isn't passed on.
- **A `report` that names an entry**: when the forge shows the issue, or the reason holds, record it with `anomaly --handle <handle> --entry <entry> --filed <issue>`, or `--filed "none: <why>"`. `<entry>` has the session that the report names: `1.A2` for `A2 of session 1`. A bare `A2` is this session's own. One that repeats another entry is filed as that one: `--filed <entry>`. Then mark the report done. It permits nothing, as ever.
- **A step that can't go on without a repair** is given up with that entry as the reason, as in *Judgments*: larch tries it again at the end, and at the next start. The others go on.
