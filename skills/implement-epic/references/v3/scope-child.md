# What a child's review covers

**Consumer**: Every reviewer that searches a child's change under protocol 3, and the two who settle what they raise.

**Contract**: What is reviewed, what is required of it, and which files say so. The command fills the marks.

**When to load**: Rendered by the command, never read by an owner.

---

The subject is what step {{step}} of epic {{epic}} changes. It implements issue {{issue}}.

What is required of it:

- the acceptance criteria of the issue, and the rest of its text;
- the decisions that apply to it, in the comments of the issue and, where the issue refers to them, in the epic. A later one overrides an earlier;
- the behavior that the change itself promises, in its description, documentation and messages.

`issue.md` is the issue with its comments, the oldest first. Other issues, in `issue-<i>.md`, are requirements only where the issue refers to them. Judge the change against these, not against its diff alone.

The rest is context, and no duty of this change:

- `epic.md`, the epic with its contracts as they stand now;
- `neighbour-<i>.md`, where there are any: issues of other steps whose work feeds this change or uses it;
- what other steps landed before it.

Read there what the change has to fit: what it gets from others, and what they expect of it. That it breaks this is a finding. That it leaves undone what another issue asks is none.
