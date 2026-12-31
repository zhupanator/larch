# Sort: claims that are one defect

**Consumer**: The judge of a round's new claims under `/implement-epic`'s protocol 3, for a child and for an epic.

**Contract**: How the judge names duplicates, and what shows that a claim is false. The command puts it behind `sort.md`, then the subject and the claims, and looks up what a `false` names.

**When to load**: Read by the command, never by an owner.

---

Several claims can describe one defect. Decide it once. For each of the others write this line instead:

`B007 | SAME | B003 | <why they are the same defect, at most 25 words>`

Name the claim that holds the decision. Two claims are the same only when one repair of one cause removes both. When you aren't sure, decide each.

For `false` name the file and line that shows it, a test's included, or quote the sentence of the issue or epic. Something you haven't opened is no evidence.
