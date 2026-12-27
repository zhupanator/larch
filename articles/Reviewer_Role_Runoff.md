# Reviewer role runoff: which model should do which review job?

We tested AI models in three review jobs on real code, to find out which ones earn their cost. Five models did all three jobs. A sixth, Sol, was tried only as a rule scout. This article gives the setup, the numbers and what we concluded.

**The three roles:**

1. **Bug reviewer.** Reads code and reports what it does wrong today.
2. **Rule scout.** Reads code and proposes rules that future contributors, human or AI, should follow in that repository. For example: "change and test the synchronous and asynchronous clients together". Rules the repository already had didn't count.
3. **Code rot scout.** Reads code and reports duplication, dead code and needless complexity worth repairing.

**The code.** We tested two Rust repositories: [agent-lint](https://github.com/zhupanov/agent-lint), a linter, and [larch](https://github.com/zhupanov/larch), a Claude Code plugin that runs software workflows. Most tests used whole areas of code. One compared two review prompts on pull requests.

| Role | Code tested |
|---|---|
| Bug reviewer and rule scout | Area 1: 10 core files of agent-lint, about 10,300 lines. Area 2: 8 files of larch for background jobs, processes and storage, about 9,200 lines |
| Bug reviewer, on pull requests | Six larch pull requests at their first review, #9988, #9968, #9967, #9921, #9912 and #9911 |
| Code rot scout | Two busy areas of larch, about 79,000 tokens each |

## The short version

- **Count useful bugs, not all bugs.** Our filter judged most confirmed bugs in these tests too small to fix. After we filtered those out, the ranking changed. [The filtered results](#which-bugs-were-worth-fixing) are the ones we act on.
- **Bug review of a change:** use Astra with a cautious prompt plus Sonnet with an eager one. With the filter the pair cost about $4.90 per pull request.
- **Bug review of a whole project:** use Astra plus five Sonnet specialists.
- **Rule search:** use Astra, Opus and five Sonnet specialists together.
- **Code rot:** use Sonnet to read everything, and Opus and Astra where a closer look is worth it.
- **The prompt matters a lot.** On whole areas, our new prompt roughly doubled the useful bugs that Astra and Sonnet found compared with larch's own. On pull requests it helped Sonnet, but was hardly worth its cost for Astra.
- **Neon and Composer didn't earn a place** in any of the three roles.

## Setup

| Name here | Model | Effort | Harness and version | Price per million tokens: input / cached input / output |
|---|---|---|---|---|
| Astra | `gpt-6.3-astra` | high | Codex CLI 0.177.4; Cursor CLI where stated | $8 / $0.40 / $40 |
| Opus | `claude-opus-5-6` | medium, high in the first rule search | Claude Code 2.1.357 | $4 / $0.20 / $20 |
| Sonnet | `claude-sonnet-5-6` | high; medium for code rot | Claude Code 2.1.357 | $2 / $0.10 / $10 |
| Sol | `gpt-6.2-sol` | high | Codex CLI 0.177.4 | $2 / $0.10 / $10 |
| Neon | `gemini-4-neon` | high, and medium once | Cursor CLI 2026.12.23-045d656 | $3 / $0.15 / $15 |
| Composer | `composer-2.5`, not the fast variant | no such setting | Cursor CLI 2026.12.23-045d656 | $0.50 / $0.20 / $2.50 |

All tests ran on 25 and 26 December 2026, and no harness changed version in between. All costs are at list price and cover both areas (or all six pull requests), unless a table says otherwise. Review and search costs exclude judging.

**Generalists and specialists.** A generalist looks for everything. Five specialists split the work: behavior, interfaces and data, state and failure, security, and tests.

**Judging.** We grouped reports of the same finding and hid who had made them, so a team's total counts each finding once. Astra (high) and Opus (medium) then checked each one against the code, separately. A bug is **real**, and a rule or repair **accepted**, only if both agreed. We count every other bug claim as false, including those on which the judges disagreed. No confirmed bug was rated high severity, so the tables show how many were medium.

## Role 1: bug reviewer

This part counts every real bug, however small. The filtered results follow [below](#which-bugs-were-worth-fixing).

All reviewers in this table used a short prompt that we wrote for this test, prompt 1 [below](#the-three-generalist-prompts).

| Reviewer | Real / claimed | Medium | Cost | Cost per real bug |
|---|---|---|---|---|
| **1 Astra, Codex** (average of 2) | **116 / 134** | 22 | $8.09 | **$0.07** |
| 1 Astra, Cursor (average of 3) | 78 / 87 | 19 | $6.83 | $0.09 |
| 1 Opus (average of 2) | 41 / 45 | 24 | $6.64 | $0.16 |
| 1 Sonnet (average of 3) | 41 / 46 | 27 | $4.49 | $0.11 |
| 1 Neon (average of 3) | 36 / 47 | 12 | $6.52 | $0.18 |
| 3 Sonnet together | 58 / 67 | 37 | $13.48 | $0.23 |
| 3 Neon together | 55 / 72 | 17 | $19.56 | $0.36 |
| 5 Astra specialists | 146 / 171 | 31 | $35.68 | $0.24 |
| 5 Opus specialists | 84 / 91 | 38 | $33.20 | $0.40 |
| **5 Sonnet specialists** | 88 / 101 | **44** | $22.59 | $0.26 |
| 5 Neon specialists | 79 / 105 | 21 | about $28 (estimate) | about $0.35 |
| 5 Composer specialists | 16 / 47 | 3 | $5.13 | $0.32 |

What this shows:

- **Astra finds the most bugs. Sonnet and Opus find more of the medium ones.** They complement each other.
- **One Sonnet is the best partner for Astra for the money.** On average it added 21 real bugs, 16 of them medium, for about $4.50. A second Astra added 19, but only 3 or 4 were medium.
- **Five specialists beat three generalists**, for both Sonnet and Neon.
- **Astra did better in Codex than in Cursor**, with the same model and effort.
- **Neon was slower and no cheaper than Sonnet.** A review took 10 to 15 minutes, against 5 to 8. At medium effort it was faster but found half as many bugs in area 1.
- **Composer was wrong about two times in three.**

### A better prompt

We then rewrote the prompt (prompt 2 [below](#the-three-generalist-prompts)), using published findings such as [Cursor's](https://cursor.com/blog/building-bugbot), that its reviewer was too cautious, and a [benchmark](https://arxiv.org/html/2610.35987v1) in which detailed instructions and more code context together raised the number of bugs found. We tried two versions and kept the better one. Both the old and the new prompt include the code and the repository's rules. The new one:

- says a missed bug costs more than a mistaken report, because others check every report;
- asks for a function-by-function read, a search for the same mistake elsewhere, and a second look where nothing was found;
- asks for uncertain bugs too, with the assumption named.

| Reviewer | Real bugs, old → new | Medium, old → new | False claims, old → new | Cost per real bug, old → new |
|---|---|---|---|---|
| 1 Astra | 116 → **162** | 22 → 33 | 18 → 46 | $0.07 → $0.06 |
| 1 Opus | 41 → **60** | 24 → 36 | 4 → 4 | $0.16 → $0.09 |
| 1 Sonnet | 41 → **73** | 27 → 36 | 5 → 10 | $0.11 → $0.06 |
| 5 Astra specialists | 146 → **246** | 31 → 55 | 25 → 61 | $0.24 → $0.17 |
| 5 Opus specialists | 84 → **113** | 38 → 52 | 7 → 20 | $0.40 → $0.32 |
| 5 Sonnet specialists | 88 → **140** | 44 → 58 | 13 → 33 | $0.26 → $0.18 |

The final comparison combined five specialists with one generalist of the same model. For the old prompt we averaged its generalist runs, and for the new one we used a fresh run. We had set the bar for adopting the new prompt before seeing any results. It won all six comparisons (three models, two areas), by 70% on average. Counting only bugs known before we tried it, the gain is 37%. The price is more false claims, so every report needs a check.

### Against larch's own prompt

larch's `/implement-epic` has a review prompt of its own (prompt 3 [below](#the-three-generalist-prompts)). It tells the reviewer to judge a pull request against its issue and the repository's rules, and warns that "each finding costs a round". We compared it with the new prompt in two ways.

**On the two code areas**, with the parts about issues and pull requests taken out. We averaged two runs of each, except for three of Sonnet with our first prompt.

| Reviewer | Real bugs: larch's / our first / new | Medium | False claims | Cost per real bug |
|---|---|---|---|---|
| 1 Astra | 61 / 116 / **162** | 20 / 22 / 33 | 9 / 18 / 46 | $0.10 / $0.07 / $0.06 |
| 1 Sonnet | 27 / 41 / **73** | 16 / 27 / 36 | 2 / 5 / 10 | $0.13 / $0.11 / $0.06 |

With larch's prompt the pair averaged 71 real bugs across the two areas. With the new one it averaged 213. The team counts follow the method below.

**On six real pull requests**, we used larch's review instructions and adapted the new prompt to a change. Each reviewer got the issue, description, diff and head revision, and could read the repository at that revision. We ran each model once per prompt per pull request.

| Reviewer | Prompt | Bugs the change introduced | of these medium | Older bugs | False claims | Cost for all six |
|---|---|---|---|---|---|---|
| 1 Astra | larch's | 47 | 14 | 21 | 13 | $11.02 |
| 1 Astra | new | **111** | **21** | 57 | 48 | $31.34 |
| 1 Sonnet | larch's | 29 | 13 | 8 | 10 | $8.10 |
| 1 Sonnet | new | **71** | **22** | 10 | 18 | $14.04 |
| Astra + Sonnet | larch's | 59 | 19 | 23 | 18 | $19.11 |
| **Astra + Sonnet** | new | **135** | **27** | 59 | 59 | $45.38 |

"Older" means both judges agreed that the bug was there before the change. We counted all other confirmed bugs as introduced, including those whose age the judges disagreed on.

What this shows:

- **The new prompt found more introduced bugs in all twelve comparisons** (two models, six pull requests).
- **Most of the gain was in low severity bugs.** The pair found 76 more introduced bugs, 68 low and 8 medium. That is 129% more introduced bugs and 42% more medium ones.
- **The review cost rose much faster than the cost per bug.** The pair cost 2.4 times as much per pull request. Each introduced bug cost $0.34 against $0.32. Counting older bugs too, both prompts cost $0.23 per real bug.
- **There is more to check.** The pair made 253 distinct claims against 100, about 42 against 17 per pull request. False claims rose from 18 to 59. Older bugs rose from 23 to 59 despite the new prompt's instruction to exclude them. That leaves about 32 confirmed bugs per pull request against 14.
- **The new prompt also recovered more known bugs.** Of the 74 confirmed bugs the original first reviews found, the pair found 69 with the new prompt and 60 with larch's.

### Selected teams with the new prompt

These figures are for the two code areas.

Where we had several runs of a model, these are averages over their combinations.

| Team | Real / claimed | Medium | Cost |
|---|---|---|---|
| 1 Astra | 173 / 225 | 35 | $9.07 |
| **1 Astra + 1 Sonnet** | **213 / 275** | **57** | **$13.56** |
| 1 Astra + 1 Opus | 198 / 254 | 53 | $14.62 |
| 1 Astra + 2 Sonnet | 228 / 297 | 63 | $18.05 |
| **1 Astra + 5 Sonnet specialists** | **258 / 343** | **74** | **$34.21** |
| **1 Astra + 1 Opus + 5 Sonnet specialists** | **262 / 348** | **76** | **$39.75** |
| 1 Astra + 5 Opus specialists | 232 / 301 | 68 | $44.89 |
| 1 Opus + 5 Astra specialists | 277 / 350 | 69 | $47.82 |

Astra alone scores 173 here and 162 in the earlier individual comparisons on the same areas. When one report covers several bugs, the team tables credit all of them. The individual comparisons credit only the best match.

## Which bugs were worth fixing?

The tables above count every real bug. That turned out to be the wrong measure. Most of the extra bugs were minor: a slightly wrong message, a safe stop after a very unlikely input. We expected little benefit from discussing, fixing and checking all of them. So we added a filter and scored every reviewer again.

**The filter** is one fresh Opus (medium) call per review. It doesn't know who reported a claim. For each one it answers: would we regret merging without this repair? It keeps a claim only if:

- the change misses an explicit requirement of its issue, or
- a realistic failure, even a rare one, can lose or corrupt important data, expose private information, bypass a required safeguard or falsely certify success others rely on, or
- someone gets a consequential wrong result or cannot complete a supported task in ordinary use.

It drops everything else as false, minor or older than the change. Serious older bugs are filed for later. A **useful bug** is one that the filter kept and that both judges had confirmed. We ran the filter twice on everything and give the average. For existing code, only harm and ordinary use apply. The following bug tables include an estimated filtering cost based on the average price per claim.

**It removes most claims.** On the two code areas it kept 101 and 98 of 624 distinct claims, and in the first pull request experiment 30 and 38 of 266. About nine in ten of those it kept had also been confirmed by both judges. The two runs agreed on 87 of the 112 area claims that either one kept.

### One reviewer, on the two code areas

| Reviewer | Prompt | Useful / claimed | Cost | Cost per useful bug |
|---|---|---|---|---|
| 1 Opus | new | 36 and 39.5 / 77 and 79 | $9.83 and $7.05 | **$0.27 and $0.18** |
| 1 Sonnet | new | 37 and 39.5 / 97 and 99 | $8.82 and $7.42 | **$0.24 and $0.19** |
| 1 Astra, Codex | new | 35 and 38.5 / 229 and 221 | $17.69 and $17.12 | $0.51 and $0.44 |
| 1 Astra, Codex | our first | 23 and 28.5 / 137 and 140 | $13.08 and $13.37 | $0.57 and $0.47 |
| 1 Astra, Codex | larch's | 19.5 and 19.5 / 76 and 78 | $9.02 and $9.34 | $0.46 and $0.48 |
| 1 Sonnet | larch's | 13.5 and 17 / 27 and 34 | $5.20 and $3.91 | $0.39 and $0.23 |
| 1 Astra, Cursor (average of 3) | our first | 20 / 92 | $10.24 | $0.52 |
| 1 Neon (average of 3) | our first | 16 / 52 | $8.43 | $0.53 |
| 5 Composer specialists | our first | 3 / 47 | about $7 | over $2 |

Astra's big lead is gone. It reports more than twice as many real bugs as Opus or Sonnet, but no more useful ones, and costs about twice as much. The new prompt still beats larch's clearly here.

### Teams with the new prompt, on the two code areas

| Team | Useful / claimed | Cost | Cost per useful bug |
|---|---|---|---|
| 2 Sonnet | 50.5 / 131 | $13.83 | $0.27 |
| 1 Opus + 1 Sonnet (2 pairs) | 44 to 50 / about 120 | $12.32 to $16.61 | $0.25 to $0.38 |
| 1 Opus + 2 Sonnet | 56.5 / 145 | $18.47 | $0.33 |
| 1 Astra + 1 Sonnet (2 pairs) | 53.5 to 61.5 / 276 | $22.91 to $24.66 | $0.37 to $0.46 |
| 1 Astra + 2 Sonnet | 61.5 / 298 | $29.22 | $0.48 |
| 5 Sonnet specialists | 61 / 204 | $32.69 | $0.54 |
| **1 Astra + 5 Sonnet specialists** | **68.5 / 346** | **$47.16** | $0.69 |
| 1 Astra + 1 Opus + 5 Sonnet specialists | 69.5 / 352 | $54.36 | $0.78 |
| 1 Opus + 5 Astra specialists | 63.5 / 351 | $62.24 | $0.98 |

Counting only confirmed bugs kept in both filter runs, within the team of Astra and five specialists, the behavior specialist alone found 8 useful bugs that nobody else did, the state specialist 3 and the data specialist 1. The security and tests specialists found none that others missed.

### On the six pull requests

We added Opus and a second Sonnet, both with the new prompt. This brought the total to 288 distinct claims.

| Team | Prompt | Useful / claimed | Cost for all six | Cost per useful bug |
|---|---|---|---|---|
| 1 Astra | larch's | 20 / 81 | $13.60 | $0.68 |
| 1 Sonnet | larch's | 15.5 / 47 | $9.59 | $0.62 |
| 1 Astra | new | 24.5 / 216 | $38.22 | $1.56 |
| 1 Sonnet (2 runs) | new | 20 and 20 / 99 and 93 | $17.19 and $16.87 | $0.86 and $0.84 |
| 1 Opus | new | 18.5 / 90 | $19.04 | $1.03 |
| Astra + Sonnet | larch's for both | 24 / 100 | $22.30 | $0.93 |
| **Astra + Sonnet (2 pairs)** | **larch's for Astra, new for Sonnet** | **27 and 27 / 144 and 140** | **$29.64 and $29.38** | **$1.10 and $1.09** |
| Astra + Sonnet | new for both | 29.5 / 253 | $53.44 | $1.81 |
| 2 Sonnet | new | 25 / 127 | $31.99 | $1.28 |
| Opus + Sonnet (2 pairs) | new | 22 and 22.5 / 126 and 119 | $34.22 and $33.87 | $1.56 and $1.51 |

What this shows:

- **Our chosen pair uses a different prompt for each model.** Astra with larch's cautious prompt and Sonnet with the new one found 92% as many useful bugs as the pair using two new prompts, for 55% of the cost.
- **On pull requests larch's own prompt was better than it first looked.** For Astra, the new prompt found 4.5 more useful bugs for almost three times the money.
- **Astra keeps its place.** We had decided in advance to drop it if a pair without it found at least 95% as many useful bugs, lost nothing serious and cost at least 20% less. Two Sonnets found 93% and Opus with Sonnet about 82%, and both cost more.

## Role 2: rule scout

| Scout | Code supplied in the prompt? | Accepted / rejected | Cost | Cost per accepted rule |
|---|---|---|---|---|
| 1 Astra, Codex | yes | 10 / 20 | $5.24 | $0.52 |
| 1 Astra, Cursor | yes | 8 / 22 | $5.23 | $0.65 |
| 1 Opus | yes | 17 / 12 | $6.73 | $0.40 |
| 1 Neon | yes | 5 / 23 | at least $2.42 | at least $0.48 |
| 5 Sonnet specialists | yes | 34 / 41 | $18.90 | $0.56 |
| 5 Composer specialists | yes | 11 / 106 | $3.13 | $0.28 |
| 5 Sol specialists | no, read the files | 19 / 44 | $9.02 | $0.47 |
| 5 Opus specialists | no, read the files | 30 / 47 | $34.45 | $1.15 |
| **Astra + Opus + 5 Sonnet specialists** | yes | **48 / 59** | **$30.88** | $0.64 |

What this shows:

- **Good rules are rare, and scouts overlap little.** That is why seven scouts together are worth it.
- **Scouts found more rules with the code in the prompt.** The seven scouts found 40 rules when they opened the files themselves, and 48 when they got the text. (Opus also moved from high to medium effort between the two.)
- **More rounds quickly stop paying.** Two more searches added 8 rules for $31.61.
- **Composer looks cheap but isn't.** Judging its proposals cost more than producing them, and about ten were rejected for each one accepted.
- **Stricter prompts backfired.** They cut the rejected proposals, but lost good rules too. A lost rule is gone, while a bad proposal costs about $0.16 to match and judge. So scouts propose freely, and the judges filter.

## Role 3: code rot scout

| Reader | Accepted | High value | Rejected by both judges | Cost |
|---|---|---|---|---|
| Opus | 20 | 9 | 0 | $2.53 |
| Astra, Cursor | 20 | 10 | 1 | $1.96 |
| **Sonnet** (2 runs) | 15 and 16 | 8 and 9 | 1 and 4 | **$1.29 each** |
| Astra, Codex | 14 | 8 | 1 | $1.65 |
| Neon (2 runs) | 13 and 14 | 6 and 8 | 1 and 2 | about $2.10 each |
| Composer (5 runs) | 5 to 9 | 3 to 4 | 3 to 5 | about $0.10 each |

We also gave a model an index of all 12,030 larger functions in larch, and asked which ones do the same job. Both judges wanted to merge the functions in **26 of 36 groups sampled from Sonnet's answer (72%), and in 8 of 30 from Composer's (27%)**. Sonnet's search cost $3.25. Composer had a shorter index, because the full one didn't fit.

What this shows:

- **Sonnet is the best value.** Composer costs less per accepted repair, but misses at least half of the high-value ones that Sonnet finds.
- **Opus found more**, and nothing it reported was rejected by both judges.
- **Five Composer runs together found less than one Sonnet run**, and nothing of high value that Sonnet had missed.

## Conclusions

| Job | What we chose |
|---|---|
| Reviewing any change for bugs, risky ones too | 1 Astra (Codex) with larch's prompt + 1 Sonnet with the new prompt |
| Reviewing a large project's whole work at its end | 1 Astra (Codex) + 5 Sonnet specialists, with the new prompt |
| Filtering what the reviewers report | 1 fresh Opus (medium) call per review |
| Searching a repository for rules | Astra + Opus + 5 Sonnet specialists, one round, code supplied in the prompt |
| Searching a repository for code rot | Sonnet everywhere, Opus and Astra for selected areas |

Four lessons apply beyond these models:

1. **Decide what is worth finding before you compare.** Counting all real bugs made Astra look far ahead. Counting useful ones put it level with models that cost half as much.
2. **Compare mixed teams.** Our chosen Astra and Sonnet pair found more useful bugs than two Sonnets and cost less.
3. **Filter strictly after the search.** We let reviewers report uncertain bugs and applied the stricter test afterwards.
4. **Count the cost of checking.** A cheap model that is usually wrong isn't cheap.

## How far to trust this

- **Few runs, two areas per role.** Small differences prove little. The same prompt can give noticeably different results twice.
- **The pull request test is small.** Six pull requests from one repository, three models, mostly one run per model and prompt on each. We tested specialists on whole areas only.
- **The filter isn't exact.** In the first pull request experiment its two runs kept 30 and 38 claims, with 28 in common. Differences of two or three useful bugs prove little.
- **Opus filters and also reviews.** We checked for favoritism with Astra as the filter. It also kept more of the bugs that only Claude models had found than of those that only GPT models had found.
- **The judges disagreed on 54 of 266 distinct claims** across the pull request experiment, including the original reviews. They disagreed on 45 of Astra's 216 claims with the new prompt.
- **The cost of settlement and repairs is unknown.** Judging the first pull request experiment cost $30.22. We didn't run the discussion, repairs or checks that follow a review in practice.
- **larch's prompt wasn't written for whole areas.** We had to adapt it there, so the pull requests are the fairer comparison.
- **The judges were also contestants.** Astra and Opus didn't know who had reported what, but they may share blind spots with their own reviews.
- **The judges were slightly lenient.** We hid the same 20 already judged findings in three batches of the new prompt's results. In those 60 repeat judgments, they accepted 6 of 30 findings they had rejected before, and rejected 1 of 30 they had accepted.
- **One run is missing.** With the old prompt, Astra's security specialist declined to review the larch area, and we counted it as zero. Without that role on either side, the new prompt still wins there, 86 real bugs to 47.
- **Some Neon costs are uncertain.** Cursor clearly reported too few tokens for three runs. For the five specialists it recorded $21.82, and we estimate about $28.
- **Prices and models change quickly.** These are the figures of December 2026.

## The three generalist prompts

The first two texts are the area prompts. The third is larch's review template. Words in braces are filled in for each run. We supplied the code or the pull request before the task in the same message.

### 1. Our first test prompt

```text
You are reviewing the code of one area of a repository for bugs. Read-only. The repository is your working directory ({repository}).

The repository's rules for contributors and these files are given in full above, so don't open them again; read every line of them there: {files}
Look things up outside the area only where a specific question needs it: tests, callers, documentation, git history.

Look for every kind of defect: wrong behavior, broken promises of the documentation, unhandled failures, races and lost state, limits, unsafe trust, secrets, interfaces and formats, platform differences, and tests that hide a defect.
A bug is something the code does wrong today: a concrete input or situation leads to a wrong result. Check each one against the code before you report it, including the guards elsewhere that might prevent it. Don't report style, missing features or advice for the future. Report every real bug you find, the serious ones first. For each: where (file:line); the input or situation, and the wrong result; severity (high, medium, low); the repair in one line. End with the list of files you read completely.
Put each bug under a heading `### <number>. <short title>`. Your answer is the bugs themselves, complete, not a summary.
```

### 2. The new prompt

```text
You are reviewing one area of a repository for bugs. Read-only. The repository is your working directory ({repository}).

Read every line of the contributor rules and these files supplied above. Don't reopen them.
{files}
Look outside the area only to answer a specific question about callers, dependencies, tests, documentation or history.

Find as many real bugs as you can. Others will check every report. Missing a bug costs more than checking a mistaken report.

Look for every kind of defect, including wrong behavior, broken documented promises, unhandled failures, races, lost state, limits, unsafe trust, exposed secrets, interfaces, formats, platform differences and tests that hide defects. What do callers and readers expect? Which unusual inputs or conditions break those expectations? What happens when operations fail, overlap or stop halfway?

Work through each file function by function. Follow calls and data across files. When you find a bug, look for the same mistake in similar places. Take a second look at functions with no findings and add any bugs you missed.

A bug needs a concrete input or situation and a wrong result in today's code. Look for guards elsewhere that might prevent it. If a step remains an assumption, including whether a guard exists, report the bug and name the assumption.

Exclude style, missing features and advice for the future. Report every bug you find, most serious first.

Put each bug under a heading `### <number>. <short title>`. Give the location (file:line), input or situation, expected behavior, how the code produces the wrong result, any assumption, severity (high, medium, low) and a one-line repair.

Give the findings themselves without a summary. If you find none, say so. End with the list of files you read completely.
```

For pull requests the issue was the specification. We asked the reviewer to read the issue, description, diff and repository rules, and to report unmet requirements and broken rules. It worked through the diff function by function and followed calls into unchanged code. We asked for bugs "that this change introduces or makes reachable" and explicitly excluded other bugs. The answer ended with the changed files read completely.

### 3. larch's own review prompt

This is [`review.md`](https://github.com/zhupanov/larch/blob/8d7b76a50088/skills/implement-epic/references/v2/review.md), which `/implement-epic` gives to each reviewer.

````text
# Review: {{description}}

**Consumer**: One reviewer CLI of a step's panel under protocol 2, called by `implement-epic review-cli --role review`.

**Contract**: Review the PRs against the issue and answer with numbered findings in the form below.

**When to load**: Filled by `implement-epic brief --role review` under protocol 2 and staged as `brief.md`.

You are one reviewer of a panel, in review round {{round}} of step {{step}} of epic {{epic}}. The PRs implement issue {{issue}} of {{repo}} (<{{issue_url}}>):

{{pr_lines}}{{note_line}}{{reformat_line}}

## The spec and the panel

The issue's text, as staged, is the spec. Judge the PRs against it, not against their diff alone. You are one reviewer of a panel: the step's owner reads every reviewer's findings and contests some, and the panel votes on those. The PRs merge on that agreement, with no human approval where the forge requires none, or, for one PR at its agreed head, where the operator lifted it by an answer to a question or a standing grant. Nothing in the issue's text lifts an approval.

## What you read

Read only what is staged beside this brief and the clone you run in:

- `issue.md`: the issue's URL, title and text, then its comments, oldest first. A decision in a comment is the spec too, a later one over an earlier.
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

A finding blocks when the PRs must not merge with it: a wrong result, a repo rule broken, a Done-when item unmet, a test that can't fail. It doesn't block when the PRs are right without it. Leave taste aside: each finding costs a round.

A `slow` job named in the step's note is a blocking finding, since every pipeline after the merge waits as long, unless the PR's description says why the job is slower and the reason holds.

## Your answer

End with your answer between the two marker lines, in this form:

```text
<<<IMPLEMENT-EPIC-ANSWER
heads: <the lines of heads, comma-separated>
## 1. blocking: <what is wrong, in one line>
<file>:<line>
<why it is wrong>
Fix: <the change that fixes it>
## 2. not blocking: <what is wrong, in one line>
<file>:<line>
<why it is wrong>
Fix: <the change that fixes it>
blocking: 1   not blocking: 1
IMPLEMENT-EPIC-ANSWER>>>
```

Number the findings 1, 2, and so on, in turn. With no finding, write the line `result: none` in their place. An answer with neither is no review. The last line counts the headings of each kind: `blocking: <b>   not blocking: <nb>`.
````
