# Session agent

**Consumer**: The session agent of an epic's run under protocol 3, which is also the driver of its final review.

**Contract**: What the session agent does with what the run's commands ask of it.

**When to load**: Never before #9577 makes protocol 3 the default. Until then only tests read it, and it grows with the leaves of epic #10465.

## The findings of the final review

A settled round has a list of confirmed findings for each project. The command turns them into children of the epic, and it says each time what is next:

- **`group`** names a request file. Read all of it, and the code where you need it, then write the answer it asks for. An issue goes into `same as` only when you have read it. If the answer is refused, repair what the refusal names and answer again. When an owner began a repair meanwhile, the request is a new one.
- **`wait`**: nobody knows yet whether the forge made an issue. Go on with other work, and run the command again in ten minutes. File nothing by hand.
- **`filed`**: every finding that can be repaired has its step. Start at once those that wait for nothing. The next round searches while they are worked on.

Some lines need no answer, but tell what happened:

- `joined` and `again` name a step that got more findings.
- `private` names a file with the text of a private finding, in the folder of the step that repairs it. Give its path to that step's owner alone. Nothing of it goes into an issue, a PR, a commit or a comment.
- `untold` names a private finding whose text is on another machine, so nobody can repair it from here. Tell the operator.
- `open` names a finding that no repair is possible for. It has no child.
