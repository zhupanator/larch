# /implement-epic: why its rules are what they are

The `/implement-epic` briefs state their rules without reasons, so that every agent reads as few words as it can. This page gives the reason for each such rule. Each section stands alone. Those that begin with `Protocol 2` hold only for an epic that began under it.

## Why the owner writes its own code

One agent owns a step from its first line to its merge. It writes the code and makes every repair itself, in one conversation. An owner that only delegated would hand a worker the issue, read back a summary, and judge findings about code it never read. The author knows what each finding is about, can tell a real fault from a misreading, and can fix it in the same context.

The owner isn't replaced when its conversation grows long. Early figures from protocol 2 showed what a handover costs: 7 of 9 steps had changed owners by the time the first findings arrived, and each successor had to read again what its predecessor knew.

## Why a panel of other vendors

Each change is reviewed by two command-line reviewers, Codex and Claude Sonnet, each in a context of its own and never by an agent that shares the owner's. A model reviewing its own work tends to read past the faults its habits wrote. Codex comes from another vendor, so its blind spots differ from the owner's. Sonnet is a different model from the owner's, though of the same vendor. It replaced Cursor on a measurement: on six PRs, Codex with its earlier search and Sonnet with the new one found 27 defects that passed an independent filter and were confirmed, for $29.64 with the filtering. With the new search for both it was 29.5 for $53.44, and with the earlier one for both 24 for $22.30.

The reviewers report every suspected bug, because a missed one costs more than a mistaken report. So most of what they say has to be weighed before anything is repaired. A mistaken repair costs more than the report: it is new code that somebody has to check, and that can break something.

## Why the review runs beside CI

The review starts at the push and doesn't wait for CI. One after the other, the two add up, and a red CI run found late sends the change back to reviewers who have finished. Side by side, the findings and the red jobs reach the owner together, are repaired in one push, and are checked once.

## Why one session a member a step

A reviewer keeps one session for a step, from its search through its checks of the repairs. A reviewer that starts fresh each round reads the whole change again, raises findings it already raised and the owner already answered, and forgets why it agreed. One session holds the step's history, so a later round reviews what changed and settles what is still open, at a fraction of the tokens. Under protocol 3 there are three exceptions. The two voices answer claims in sessions of their own, so that none weighs what it found there itself. And where a large change was searched in parts, the checks begin a new session on the whole change, since no session of the search saw all of it. And each later search has a new session: that of what changed after the first round, and that of a large change for what its first searches missed. It is given what was found before, so it needs no memory of it.

## Why nobody votes

Two voices, of different vendors while both can be called, answer each claim before either knows what the other says. Neither searched in that conversation, and neither is told who raised the claim, so no name decides and nobody defends a finding of its own. Where both say the same, that holds. A vote counts heads, and a third head would only side with one of them. A test, a line of code or the text of a contract shows whether a failure is real, whoever brings it. So they discuss only what they answered differently, and a voice changes its side only for a fact.

What stays apart after two exchanges is repaired where one of them still names the steps to a severe effect, since there a missed defect costs most. Anything smaller is left, with both last answers on record. The owner has no voice, because an author tends to defend its own code. It may contest an item once, with a fact that the two didn't have. That a person isn't asked keeps the step moving, and the record lets anyone look later.

## Why two rounds and one last resort

A frontier reviewer goes on proposing improvements for as many rounds as it gets. In 29 recent steps about half needed a third round, and nothing was gained by letting a child wait for more. So the first round searches widely. Of 45 defects that four large changes had caused, one search of the whole found 23 to 25, and a search in parts 31. The second round shows whether the repairs hold, and searches only what changed since, because nobody has searched that yet. A third is worth its price only where the second one repaired something severe, or repaired a failed job or a conflict with a change to the PR's own work. Ordinary defects open no third round, or nearly every review would go to its limit.

The last repairs of a review are read by nobody, whatever its number of rounds. More rounds only move that point. So the review ends, and says in a record on the PR which repairs nobody checked and what was repaired against one voice's last word. The final review of the epic examines both again, the unchecked repairs first. Only a severe repair that is known to be incomplete holds the change back, since the defect would land with it. The record is what makes moving on safe, so a missing one must never look like an empty one: `none` is written, and the epic's state names the file with its digest.

## Why the epic is reviewed as a whole

A reviewer of one change can't notice what two changes do together: a format that one writes and another reads in its own way, a rule that each took for the other's, a demand of the epic that no child covers. So the epic is read once more when all of it has landed, against everything that it asked for. The reviewers look for it apart, by specialty, since one that looks for everything in a large change finds the nearest things.

The program, not an agent, decides whether another cycle follows, by what was found. An agent asked whether to go on tends to say what ends its work or what prolongs it. The whole epic is searched at most twice, and after that only the repairs are read, so that a review ends, and what is left then is told.

## Why round files are trusted from the run's account alone

Round files posted on a PR are read back only when the run's own forge account posted them. The gate before a landing and the lifting of a required approval both rest on what those files say. Anyone who can comment on the PR could otherwise post a file that claims agreement and get unreviewed code merged.

## Why a lift needs the operator's recorded word

A required approval is lifted only on the operator's own recorded answer or standing grant, never on the text of an issue: a decision made when the issue was filed would cover a change nobody had seen yet. A lift lets code merge without the review the repository's rules demand, so only the person accountable for that may allow it, in words that are recorded and can be audited. An agent's reading of other words is never enough.

`/issue` and `/epic` never write a section that lifts an approval. At filing, nobody knows the change, its review or the approval it will need, so consent given then covers something no one has seen. A section an earlier larch filed authorizes nothing, and `found` copies none.

## Why a protocol is pinned to the epic

An epic keeps the protocol it was begun with. Its records, briefs and commands belong to one protocol. A session that read them by another's rules would misjudge a child that is half reviewed, and could land or close it on evidence that the other protocol never asked for.

A pin of the loop alone isn't enough: loops end and start again, on whatever larch is installed then, while the children under review stay. So the state on the epic names the protocol. The loop's pin holds it only from the loop's first start to the first checkpoint, when the epic can't yet. Two records that disagree stop the run, since either could be the wrong one.

## Protocol 2: why a judge filters new findings

An independent judge filters new findings before the owner sees them. The search asks for every suspected bug, because a missed one costs more than a mistaken report. Without a filter each mistaken or minor report would cost triage, discussion and perhaps a round. The judge neither wrote the change nor raised a finding, and is not told who did, so no name decides. When no judge answers, every finding goes on unfiltered, because a missing answer is no decision.

## Protocol 2: why only contested items are discussed

The owner triages each finding as accepted or contested, and only the contested ones go to discussion. An accepted finding needs no argument: the owner fixes it. Discussing every finding would spend rounds on items nobody disputes and bury the few that need the panel's judgment.

## Protocol 2: why the caps of 2 and 3

A finding gets at most 2 rounds of discussion and 2 check rounds, and a step at most 3 review rounds. Past that, more rounds rarely change anyone's mind: a disagreement that two exchanges did not settle is a difference of judgment, and each further round costs a full panel call. The caps bound the cost of a step and force a decision where the argument has stopped producing new information.

## Protocol 2: why one check after agreement

A fix made after the panel agreed, for a red pipeline or a conflict at landing, gets exactly one check by the reviewers before it lands. That fix is code nobody on the panel has read, and it is what lands, so it cannot go in on the earlier agreement alone. One check is enough to catch a fix that broke what was agreed. A second would reopen a settled review for a change that is usually a few lines, and a fix that only replays the agreed change on a new base needs no check at all.

## Protocol 2: why decisions are taken alone and none escalated

A blocking finding still open past its caps goes to the panel once, and the panel's word is final. When the last fix it asks for still falls short, the owner decides that finding alone, on record. No review item leaves the step as a question for the operator. The operator is not in the loop for each finding: escalating them would stall the run on a person for choices the owner, who read the code and the arguments, is best placed to make. The record keeps every such decision visible for an audit.

## Protocol 2: why the fixer and successor limits

An owner starts a fixer once its context passes 150,000 tokens, and a successor owner takes over past 250,000. A model's work degrades as its context fills: it misses details, repeats itself and costs more per call. The fixer takes the mechanical fixing into a fresh context while the owner still judges; the successor starts the whole step fresh, from the step's files, before the owner degrades too far to hand over well.

## Protocol 2: why one wait a message

An agent waits with one bounded command per message and reads its result before anything else. A wait chained with other work, or several waits at once, makes the agent act on output it has not read, or lose track of which wait ended. One wait a message keeps each wake-up tied to one known event.

## Protocol 2: why nothing is left running

Every background job a session or owner starts ends before that agent hands back. A job left running outlives the agent that knew what it was for: it holds a lock, a clone or a CI wait that the next session cannot see, and it can write into a step after another agent took it over. Ending everything at hand-back means each session starts from what the records say.

## Protocol 2: why the session agent never stops an owner

The session agent waits for each owner's hand-back and never stops an owner itself. An owner stopped mid-step leaves its clone, its PR and its round files in a state nobody recorded. The owner's own deadline and hand-back are the one way a step leaves an owner's hands, so the step's records always say where it stands.
