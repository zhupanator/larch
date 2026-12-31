# Session agent

**Consumer**: The session agent of an epic's run under protocol 3.

**Contract**: The host actions that the run's commands ask of the session agent. It judges no finding and no grouping.

**When to load**: Never before #9577 makes protocol 3 the default. Until then only tests read it, and it grows with the leaves of epic #10465.

## The findings of the final review

The `session` command runs the review. It starts the review's one driver with the arguments that it prints, wakes it for each question, and runs the job that calls the reviewers. Its actions are those of a step: do the call, and answer with `--started` or `--failed`. The name `@cycle-<n>` stands where a step's would. You take no part in the review, and relay nothing between the driver and the reviewers.

- **`judge @cycle-<n>:grand-review-<k>`**, or `grand-check` or `grand-resolve` in its place, says why the round, the check or the resolution is held. Put that right, or let the operator do it. Then give its `then` line, and the job goes on from its records. Without that the session ends, and the next one takes the round up.
- **A `--lost` line** names a launch whose end nobody knows. Run it only once you know that the launch doesn't run any more. It counts as a failed attempt then.
- **The end of a round** gives its snapshot, coverage, counts and findings. The command made them of the records: repeat them as they are.

The command turns the confirmed findings of a settled round into children of the epic. It asks the driver which findings one child repairs. File nothing by hand.

- **A refusal that names a line `repair-waits`**: a repair that the issue waits for isn't listed yet. Let the job go on in some minutes. Take the digest out of that line only when that repair is gone for good.

Some lines, each given once as `judge @cycle-<n>`, tell what happened:

- `joined` and `again` name a step that got more findings.
- `private` names a file with the text of a private finding, in the folder of the step that repairs it. Give its path to that step's owner alone. Nothing of it goes into an issue, a PR, a commit or a comment.
- `untold` names a private finding whose text is on another machine, and its step if it has one. It can't be repaired from here. Tell the operator.
- `open` names a finding that no repair is possible for. It has no child.
- `moved` names a finding whose child was moved out of the epic. It gets no other one.

## The older defects of a step's review

`judge <step>:older` lists what the filing of older defects waits for. Nothing of the step waits for it. Read what its lines name, write your answer to a file, and run its `command` with it:

```text
## <round> <claim>
at: <each issue that you read, comma-separated>
same: <the one of them that is this defect>
title: <the defect in one line>
failure: <what goes wrong, and when>
evidence: <test|contract|code|run> <where>: <what it shows>
```

- **`look <round> <claim>`**: one of the issues in its `maybe` lines may be this defect. Read them all, and name them after `at`. Leave `same` out when none is.
- **`word <round> <claim>`**: the review's words can't go to that project. A `words` line names the folder with the review's own: `sorted.json` has a claim by its id, and `settlement.json` and the `positions-*.json` have what an item, such as `R1-B001a`, was settled as. Write the last three lines, with nothing that its readers may not see.
- **`failed`**: run the command again without `--looked`.

## The end of the epic

`finish` takes the file with your words for the operator: what the epic delivered, in a few sentences. It adds the figures itself, so give none.

- **`missing …` and `open …`**: the epic isn't finished, and each line names one thing. Don't close the epic or an issue by hand to get past a line. Do what `next` gives, then run `finish` again.
- **`missing checkpoint`**: run `checkpoint`, then `finish`.
- **`open epic <ref>`**: larch closes no epic that holds another. Ask the operator to move it out, or to close this epic by hand.
- **A refusal that ends with ``Run `finish` again``**: do that. It asks the epic first, so nothing is closed twice.
- **`closed` or `already-closed`**: the epic is finished, and `summary` names the file for your hand-back.
