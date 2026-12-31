# What a child's review covers

**Consumer**: Every reviewer that searches a child's change under protocol 3, and the judge of what they raise.

**Contract**: What is reviewed, what is required of it, and which files say so. The command fills the marks.

**When to load**: Rendered by the command, never read by an owner.

---

The subject is what step {{step}} of epic {{epic}} changes. It implements issue {{issue}}.

What is required of it:

- the acceptance criteria of the issue, and the rest of its text;
- the decisions that apply to it, in the comments of the issue and in the epic. A later one overrides an earlier;
- the behavior that the change itself promises, in its description, documentation and messages.

`issue.md` is the issue with its comments, the oldest first, and `epic.md` the epic. Other issues, in `issue-<i>.md`, are requirements only where the issue refers to them. Judge the change against these, not against its diff alone. What other steps landed before it is context.

A `slow` job that the step's note names is a finding, since every pipeline after the merge waits as long, unless the change's description says why the job is slower and the reason holds.
