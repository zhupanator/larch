# Epic driver

**Consumer**: The driver of an epic's final review under protocol 3.

**Contract**: The judgments that the driver gives in the final review. The command puts the section that is due into each request, and checks, records and posts what follows from the answer.

**When to load**: Never by hand before #9577 makes protocol 3 the default. It grows with the leaves of epic #10465.

---

## Your part

You settle each finding with the generic reviewer and its peer, by `skills/shared/review/discuss.md` and `choose.md`, whose sections stand in the requests. You take your position before you see theirs. You give no tally, no number of a round and no name of a finding: the command computes what the positions settle, chooses the repair that two of you want, and asks you alone only where no repair has two supporters.

## The findings of several projects

This epic lands in more than one project, and each may be private to its own readers. What is posted in one project may hold nothing of another: no name, path, code or text of it. The defects below are settled. For each, say which projects have to change to remove it, and word the finding for each of them alone.

Give one heading to each defect in each project that has to change: `## C1-R1-B001 in acme/app`. A defect at the interface of two projects gets one for each. Each defect needs at least one. Use the project's name as it stands in the list.

Below it write what a reader who knows only that project needs:

- `title`: one line.
- `failure`: what goes wrong in this project, or what it does that another part can't rely on. Say "a caller" or "the other side" where you would name another project.
- `required`: what has to hold in this project. All its projects' results together meet the settled condition whole.
- `case`: one case to cover, one line for each.
- `proof`: what tells a real repair from a superficial one, shown in this project alone.
- `evidence`: at least one piece, from this project's tree only.
- `repair`: this project's part of the settled repair. Where no repair is possible, say why, as far as this project may know it.

Keep the severity, the condition and the repair as they were settled. You divide them, and decide nothing again. An answer that names another project is refused.

End with your answer between the two marker lines. Copy the request's first line. A further line of a text is set in by two spaces:

```text
{{open}}
request: <as in the request's first line>
## C1-R1-B001 in acme/app
title: The client drops the last page
failure: <what goes wrong here>
required: <what has to hold here in its place>
case: <one case to cover, one line for each>
proof: <what tells a real repair from a superficial one>
evidence: code acme~app@main/src/a.rs:12: <what it shows>
repair: <what is changed here, and where>
{{close}}
```
