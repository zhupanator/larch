# Reviewer role runoff: which model should do which review job?

We tested AI models in three review jobs on real code, to find out which ones earn their cost. Five models did all three jobs. A sixth, Sol, was tried only as a rule scout. This article gives the setup, the numbers and what we concluded.

**The three roles:**

1. **Bug reviewer.** Reads code and reports what it does wrong today.
2. **Rule scout.** Reads code and proposes rules that future contributors, human or AI, should follow in that repository. For example: "change and test the synchronous and asynchronous clients together". Rules the repository already had didn't count.
3. **Code rot scout.** Reads code and reports duplication, dead code and needless complexity worth repairing.

**The code.** Everything in the tables below is Rust from two public repositories: [agent-lint](https://github.com/zhupanov/agent-lint), a linter, and [larch](https://github.com/zhupanov/larch), a Claude Code plugin that runs software workflows. Reviewers read whole areas of code, not pull request diffs.

| Role | Code tested |
|---|---|
| Bug reviewer and rule scout | Area 1: 10 core files of agent-lint, about 10,300 lines. Area 2: 8 files of larch for background jobs, processes and storage, about 9,200 lines |
| Code rot scout | Two busy areas of larch, about 79,000 tokens each |

## The short version

- **Bug review:** use Astra plus Sonnet. One of each finds more than any single reviewer we tried, at about $7 per area.
- **Rule search:** use Astra, Opus and five Sonnet specialists together.
- **Code rot:** use Sonnet to read everything, and Opus and Astra where a closer look is worth it.
- **The prompt matters a lot.** A better one found 70% more real bugs on average, and lowered the cost of each.
- **Neon and Composer didn't earn a place** in any of the three roles.

## Setup

| Name here | Model | Effort | Harness and version | Price per million tokens: input / cached input / output |
|---|---|---|---|---|
| Astra | `gpt-6.3-astra` | high | Codex CLI 0.177.4; Cursor CLI where stated | $8 / $0.40 / $40 |
| Opus | `claude-opus-5-6` | medium | Claude Code 2.1.357 | $4 / $0.20 / $20 |
| Sonnet | `claude-sonnet-5-6` | high; medium for code rot | Claude Code 2.1.357 | $2 / $0.10 / $10 |
| Sol | `gpt-6.2-sol` | high | Codex CLI 0.177.4 | $2 / $0.10 / $10 |
| Neon | `gemini-4-neon` | high, and medium once | Cursor CLI 2026.12.23-045d656 | $3 / $0.15 / $15 |
| Composer | `composer-2.5`, not the fast variant | no such setting | Cursor CLI 2026.12.23-045d656 | $0.50 / $0.20 / $2.50 |

All tests ran on 25 and 26 December 2026, and no harness changed version in between. All costs are at list price and cover both areas, unless a table says otherwise. They don't include judging.

**Generalists and specialists.** A generalist looks for everything. Five specialists split the work: behavior, interfaces and data, state and failure, security, and tests.

**Judging.** We grouped reports of the same finding and hid who had made them, so a team's total counts each finding once. Astra (high) and Opus (medium) then checked each one against the code, separately. A bug is **real**, and a rule or repair **accepted**, only if both agreed. No confirmed bug was rated high severity, so the tables show how many were medium.

## Role 1: bug reviewer

All reviewers in this table used a short prompt that we wrote for this test. It isn't one of larch's own review prompts.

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

We then rewrote the prompt, using published findings such as [Cursor's](https://cursor.com/blog/building-bugbot), that its reviewer was too cautious, and a [benchmark](https://arxiv.org/html/2610.35987v1) in which detailed instructions and more code context together raised the number of bugs found. We tried two versions and kept the better one. Both the old and the new prompt include the code and the repository's rules. The new one:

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

### Selected teams with the new prompt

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

Astra alone scores higher here than in the previous table because of how we count. When one report covers several bugs, this table credits all of them, and the previous one credits only the best match.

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

- **Sonnet is the best value.** Composer costs less per accepted repair, but misses more than half of the high-value ones that Sonnet finds.
- **Opus found more**, and nothing it reported was rejected by both judges.
- **Five Composer runs together found less than one Sonnet run**, and nothing of high value that Sonnet had missed.

## Conclusions

| Job | What we chose |
|---|---|
| Reviewing an ordinary change for bugs | 1 Astra (Codex) + 1 Sonnet, with the new prompt |
| Reviewing a risky change | 1 Astra (Codex) + 5 Sonnet specialists, with the new prompt |
| Reviewing a large project's whole work at its end | 1 Astra (Codex) + 1 Opus + 5 Sonnet specialists, with the new prompt |
| Searching a repository for rules | Astra + Opus + 5 Sonnet specialists, one round, code supplied in the prompt |
| Searching a repository for code rot | Sonnet everywhere, Opus and Astra for selected areas |

Three lessons apply beyond these models:

1. **Mix vendors.** Adding Sonnet to Astra found far more extra medium bugs than adding a second Astra.
2. **Let reviewers speak freely, and check afterwards.** Asking them to be careful hides good findings.
3. **Count the cost of checking.** A cheap model that is usually wrong isn't cheap.

## How far to trust this

- **Few runs, two areas per role.** Small differences prove little. The same prompt can give noticeably different results twice.
- **The old prompt was our own first attempt.** The 70% gain is over that prompt. We didn't test the review prompts that larch uses in production.
- **Whole code areas, not pull requests.** We haven't tested whether the numbers carry over to diffs. There, the prompt should ask only for bugs the change introduces or makes reachable.
- **The judges were also contestants.** Astra and Opus didn't know who had reported what, but they may share blind spots with their own reviews.
- **The judges were slightly lenient.** We hid the same 20 already judged findings in three batches of the new prompt's results. In those 60 repeat judgments, they accepted 6 of 30 findings they had rejected before, and rejected 1 of 30 they had accepted.
- **One run is missing.** With the old prompt, Astra's security specialist declined to review the larch area, and we counted it as zero. Without that role on either side, the new prompt still wins there, 86 real bugs to 47.
- **Some Neon costs are uncertain.** Cursor clearly reported too few tokens for three runs. For the five specialists it recorded $21.82, and we estimate about $28.
- **Prices and models change quickly.** These are the figures of December 2026.
