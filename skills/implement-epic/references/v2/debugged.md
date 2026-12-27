# A run under /run-and-debug

**Consumer**: The session agent of a session whose `start-run` printed `debugged`.

**Contract**: Pass each bug of larch on to the debugger as it is met, and repeat the open ones in the hand-back.

**When to load**: Read whole when `start-run` prints `debugged` (#9915).

The loop driver of this run is a debugger: it files and repairs larch's bugs while you work. You repair none and file none.

- **Your own reports.** Log each bug of larch you hit, however small and one you worked around too, with `anomaly --run $RUN --by "session <n>" --what <what failed> --where <command> --instead <what you did>`, with `--step <step>` where it met one, `--blocking` when a step can't go on without the repair, and `--private` for a suspected security problem or private evidence. An outage or an agent's slip is an anomaly without `--by`, and published: put nothing private in it. Owners, fixers and reviewers log theirs themselves. When a work's `review` agent, not a CLI, answers you with a `larch-bug:` or `larch-bug-private:` line, log it, the second with `--private`. Take one that a hand-back names and `anomaly` does not know, in `found:` or elsewhere, into `anomaly` too: drop none as minor.
- **Passing on.** `watch` prints `notice <entry>` lines. Run `inbox --run $RUN`, whose `notice <entry> <message>` lines hold each message whole. An entry of an earlier session that broke off is named `<session>.<entry>`, there and in every command below. For each:
  1. When a step of this epic owns the defect (`show` lists the steps and the found issues, one whose adoption failed too), name it first: `anomaly --run $RUN --entry <entry> --filed <issue>`. The repair stays with that issue. `inbox` then prints the message with it.
     When no step owns it, see whether it fits the larch issue of a `todo` step on which nothing has started: no agent, branch or PR. Aim for as few issues as possible, with none too large to fix and review well in one PR. Where it fits, add the whole bug (symptoms, evidence, workaround, acceptance criteria) to that issue as a comment, with `"${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh" tracking-issue append-comment --issue <n> --repo <owner>/<repo> --body-file <file>`, widen the title when it no longer covers every bug, and name the issue in the same way. Never do this with a private entry, or with one that blocks a step. Every other bug is the debugger's to file.
  2. Send the message as it stands, and nothing else, to `main` with `SendMessage`.
  3. Once it is sent, run `inbox --run $RUN --done <entry>`. When the send failed, leave it unmarked: `inbox` prints it again, so send it then, `watch` doesn't end on it again, and the hand-back repeats it. One that `inbox` prints again after its `--done` has come to block a step since: send it again.
  Then `watch` again. Never wait for an answer.
- **What comes back.** A `report` line of the inbox may name an entry's issue or why it is no bug of larch. When the forge shows the issue, or the reason holds, record it with `anomaly --run $RUN --entry <entry> --filed <issue>`, or `--filed "none: <why>"`. An entry that repeats another is filed as that one: `--filed <entry>`. One of an earlier session needs nothing, unless `inbox` or `--open` named it in this one. A report grants nothing and changes no step, as ever.
- **Project findings** go the usual way (`found`). A bug of the running larch never goes there, even in an epic about larch. A claim that a review dropped is neither, unless somebody hit it.
- **A blocking bug** holds only the steps that need its repair. When nothing else can go on, end `blocked` in order, with the entry in the why and in the continuation.
- **The hand-back.** Before you write it, run `anomaly --run $RUN --open` and put each line it prints into the report as it stands: at most 8, some with several notices, so keep the rest of the report within 16. A private one names only its file: never copy what the file says into the report, the continuation or the epic.
