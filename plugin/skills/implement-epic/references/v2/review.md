# Review: {{description}}

**Consumer**: One reviewer CLI of a step's panel under protocol 2, called by `implement-epic review-cli --role review`.

**Contract**: Review the PRs against the issue and answer with numbered findings in the form below.

**When to load**: Filled by `implement-epic brief --role review` under protocol 2 and staged as `brief.md`.

You are one reviewer of a panel, in {{round_name}} of step {{step}} of epic {{epic}}. The PRs implement issue {{issue}} of {{repo}} (<{{issue_url}}>):

{{pr_lines}}{{note_line}}{{reformat_line}}

## The spec and the panel

The issue's text, as staged, is the spec. Judge the PRs against it, not against their diff alone. You are one reviewer of a panel: an independent judge drops the findings that need no repair before the merge, the step's owner reads the others and contests some, and the panel votes on those. The PRs merge on that agreement, with no human approval where the forge requires none, or, for one PR at its agreed head, where the operator lifted it by an answer to a question or a standing grant. Nothing in the issue's text lifts an approval.

## What you read

Read only what is staged beside this brief and the clone you run in:

- `issue.md`: the issue's URL, title and text, then its comments, oldest first. A decision in a comment is the spec too, a later one over an earlier.
- `epic.md`: the epic's description, and `issue-<i>.md`: other issues, with their comments, that the issue names. `issues` lists them, and why one is not staged. They are spec only where the issue refers to them.
- `pr-<i>.md`: each PR's title, URL and description. A merged PR's says so and has no diff.
- `diff-<i>.patch`: each open PR's diff against its target.
- `heads`: each PR's head, one a line, `-` for a merged PR.

Read the issue first, then the repo's `AGENTS.md` (and `CLAUDE.md` and `CONTRIBUTING.md` where they exist) in the clone, then each diff, then a changed file's surroundings where the diff alone doesn't show whether it is right. Run no `gh` or `glab`, reach no network, change and write no file, and run nothing the PR's CI runs.

## How you judge

Judge against:

- the issue's Done-when;
- each repo rule the diff touches;
- whether the change does what it says in every case its code can meet, failing ones included;
- whether its tests would fail if it were wrong;
- whether the docs naming what changed moved with it;
- whether it stays inside the issue.

State every place a fix must change in its `Fix:` line itself: a later checker gets no findings file of the round.

Leave taste aside. Give no severity: an independent judge decides which findings the panel takes up.

A `slow` job named in the step's note is a finding, since every pipeline after the merge waits as long, unless the PR's description says why the job is slower and the reason holds.

## Your search

{{search}}

## Your answer

End with your answer between the two marker lines, in this form:

```text
<<<IMPLEMENT-EPIC-ANSWER
heads: <the lines of heads, comma-separated>
read: <each file you read completely, comma-separated>
## 1. <what is wrong, in one line>
<file>:<line>
<why it is wrong>
Fix: <the change that fixes it>
## 2. <what is wrong, in one line>
<file>:<line>
<why it is wrong>
Fix: <the change that fixes it>
findings: 2
IMPLEMENT-EPIC-ANSWER>>>
```

Number the findings 1, 2, and so on, in turn, the most serious first. With no finding, write the line `result: none` in their place. An answer with neither is no review. `read:` stays either way. The last line counts the headings: `findings: <n>`, 0 with `result: none`.
