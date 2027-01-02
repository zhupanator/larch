# Choose: the repair of an epic's findings

**Consumer**: The negotiators of the final review of an epic under `/implement-epic`'s protocol 3, and its driver.

**Contract**: How the negotiators name repairs and defects known from earlier rounds, and what the driver decides when no repair has two supporters. The command puts the sections that apply behind `discuss.md`'s, counts the supporters and records everyone's view.

**When to load**: Read by the command, never by hand.

---

## The repair

Here the negotiators choose the repair too. First settle for yourself what it must achieve, then name the repairs that achieve it, with these lines below the item:

- `repair: <what is changed, and where>`: the one you want, at most one. Prefer the smallest that meets the condition whole. One that breaks an entry of the repository's `ARCHITECTURAL_INVARIANTS.md`, or departs from its `ARCHITECTURAL_GUIDELINES.md` where the entry's own exception doesn't hold, is never adequate.
- `adequate: <what is changed, and where>`: another one that would do as well, one line for each.

Write `as B001.1` for the repair that this proposal of the item gives. One that was proposed for another item you write out. In the second exchange the repairs named so far stand numbered below the item: write `as 2` for the second one, and name again each one that you still call adequate. A repair that you don't name counts as inadequate to you. There the conditions that the others gave stand too, and what is settled joins those that somebody still holds. So name only repairs that meet each of them that you can't refute. Take one of them over with `condition: as <role>` where you can: demand something new there, and what the others name no longer counts, since they couldn't judge it against that. Leave both lines out when you know none that meets the condition.

A repair that two of you want is chosen. A dispute about the way never removes the defect.

## The earlier defects

Earlier rounds of this review confirmed the defects listed here, and their repair is under way or done. When an item is one of them, however it is worded, add a line `known: C1-R1-B002` below it, with that defect's name. It is the same defect when the same cause leads to the same failure, so that the repair required there would remove it whole. The same mistake in another place is a defect of its own, and gets no such line. Judge the item itself as every other one. In the second exchange give the line again, or name with `changed by` why not.

What two of you take for a known defect is that defect come back. It isn't counted again.

## The driver's choice

No repair of the items below is wanted by two negotiators who knew all that it must achieve. The discussion is over, and the driver decides alone. What a repair must achieve is settled and stands below each item. The repair is checked against it afterwards.

Whichever you choose or write breaks no entry of an `ARCHITECTURAL_INVARIANTS.md`, and departs from an `ARCHITECTURAL_GUIDELINES.md` only where the entry's own exception holds. What nobody can repair within them is infeasible.

Give each item one heading and nothing that doesn't apply:

- `## C1-R1-B001. as 2`: the repair with that number. Where negotiators named adequate ones, choose the smallest of them that meets the settled condition whole.
- `## C1-R1-B001. written`, with a line `repair: <what is changed, and where>`: only where nobody named one. Write the smallest that meets the settled condition.
- `## C1-R1-B001. infeasible: <why>`: only where nobody named one, and none is possible. The defect stays open with that reason.

If you can't read something you need for a choice, don't guess: give a line `unread: <what, and why>` below the `request:` line in place of all headings. The call then has no result, and is made again.

Where each repair that stands below an item breaks such an entry, you may write one or call it infeasible all the same. Then add a line for each of them, in their order: `breaks: 1 <the entry's file, by its path below rules/>:<line>: <how that repair breaks it>`.

End with your answer between the two marker lines. Copy the request's first line:

```text
{{open}}
request: <as in the request's first line>
## C1-R1-B001. as 2
{{close}}
```
