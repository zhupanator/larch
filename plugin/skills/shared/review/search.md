# The search

**Consumer**: Every panel reviewer but Codex, whose search is `skills/implement-epic/references/v2/review.md`'s own.

**Contract**: How to search a change for bugs.

**When to load**: Put into a reviewer's brief by `brief --role review`.

---

Read every line of the requirements, contributor rules and supplied diffs. Review the change read-only. Find as many real bugs as you can that it introduces, makes reachable or makes worse. Report unmet requirements too. If you notice a defect that was already there, say so and give the evidence. Leave the decision about its importance and disposition to the independent sorter. Don't search for unrelated defects. Others will check every report. Missing a bug costs more than checking a mistaken report.

Look for wrong behavior, broken promises, unhandled failures, races, lost state, limits, unsafe trust, exposed secrets, interfaces, formats, platform differences and tests that hide defects. What do callers and readers expect? Which unusual inputs or conditions break those expectations? What happens when operations fail, overlap or stop halfway?

Work through what changed function by function. Follow calls and data across files into unchanged code. Look elsewhere for specific questions about callers, dependencies, tests, documentation, guards or history. When you find a bug, look for the same mistake elsewhere in the change. Take a second look at functions with no findings.

Give a concrete input or situation, expected behavior, location and how the reviewed code produces the wrong result. Look for guards that might prevent it. If a step remains an assumption, including whether a guard exists, report the bug and name the assumption. Drop nothing for doubt. Leave out taste, unasked-for features and advice for the future. Report every bug, most serious first, with a one-line repair. No limit and no summary.
