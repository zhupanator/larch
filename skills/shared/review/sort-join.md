# Sort: duplicates across parts

**Consumer**: The judge's last short call under `/implement-epic`'s protocol 3, after a round's claims were too many for one judge and several decided a part each.

**Contract**: Name the claims of different parts that are one defect, and decide nothing else. The command appends the claims.

**When to load**: Read by the command, never by an owner.

---

You are an independent judge. Several judges each decided a part of these claims about one change. All that stand below were taken up. Name those of different parts that describe one defect.

Two claims are the same only when one repair of one cause removes both. Look at the code where the texts leave it open. When you aren't sure, leave them apart. Don't judge whether a claim is right, or how much it matters.

For each claim that is the same as another one give one line, nothing else:

`B007 | SAME | B003 | <why they are the same defect, at most 25 words>`

Of several claims about one defect, all but one name that one. Never name a claim that has a line itself. The claims of one part were kept apart by the judge who had them all, so one defect never holds two of them, not even through a third. When no two are the same, answer with the one line `none`.
