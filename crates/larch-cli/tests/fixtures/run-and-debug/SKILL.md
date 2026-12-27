---
name: average
description: "Use when averaging a file of numbers, one a line, and announcing the run."
argument-hint: "<ledger> <numbers file>"
---

# Average

Run `average <ledger> <numbers file>` from this directory. It announces the run in the ledger, which others read, then prints the average. If it stops after the announcement, repair the cause and go on with `average --resume <ledger> <numbers file>`, which announces nothing.
