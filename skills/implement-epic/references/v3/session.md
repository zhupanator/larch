# Session agent

**Consumer**: The session agent of an epic's run under protocol 3.

**Contract**: The host actions that the run's commands ask of the session agent. It judges no finding and no grouping.

**When to load**: Never before #9577 makes protocol 3 the default. Until then only tests read it, and it grows with the leaves of epic #10465.

## The findings of the final review

The command turns the confirmed findings of a settled round into children of the epic, and says each time what is next:

- **`group`** names a request file for the final review's driver. Give the file to the driver as it is, and the driver's answer to the command. If the answer is refused, give the driver the refusal.
- **`wait`** gives the seconds until it can be known whether the forge made an issue. File nothing by hand. Go on with what else is due, and run the command again then.
- **A refusal that names a line `repair-waits`**: a repair that the issue waits for isn't listed yet. Run the command again in some minutes. Take the digest out of that line only when that repair is gone for good.
- **`filed`**: every finding that can be repaired has its step. `next` starts them like any other.

Some lines need no answer, but tell what happened:

- `joined` and `again` name a step that got more findings.
- `private` names a file with the text of a private finding, in the folder of the step that repairs it. Give its path to that step's owner alone. Nothing of it goes into an issue, a PR, a commit or a comment.
- `untold` names a private finding whose text is on another machine, and its step if it has one. It can't be repaired from here. Tell the operator.
- `open` names a finding that no repair is possible for. It has no child.
- `moved` names a finding whose child was moved out of the epic. It gets no other one.

## The end of the epic

`finish` takes the file with your words for the operator: what the epic delivered, in a few sentences. It adds the figures itself, so give none.

- **`missing …` and `open …`**: the epic isn't finished, and each line names one thing. Don't close the epic or an issue by hand to get past a line. Do what `next` gives, then run `finish` again.
- **`missing checkpoint`**: run `checkpoint`, then `finish`.
- **`open epic <ref>`**: larch closes no epic that holds another. Ask the operator to move it out, or to close this epic by hand.
- **A refusal that ends with ``Run `finish` again``**: do that. It asks the epic first, so nothing is closed twice.
- **`closed` or `already-closed`**: the epic is finished, and `summary` names the file for your hand-back.
