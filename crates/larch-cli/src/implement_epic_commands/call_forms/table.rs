//! The forms themselves.

use super::Role::{self, Owner, Session, Skill};

/// Each form with who uses it, nobody for one of protocol 2 alone. Of a value
/// `a|b` without `<` one word is meant, `[…]` may be left out as a whole, and
/// `...` stands after what may come again. The forms of a verb differ in what
/// they require. An option that none of them has is one of protocol 2.
pub const FORMS: &[(&[Role], &str)] = &[
    (
        &[Owner],
        "owner-turn --run <run> --step <step> [--account <file>]",
    ),
    (
        &[Owner],
        "own-text --run <run> --step <step> [--pr <PR> --text <file>] [--left <place>]",
    ),
    (&[Skill], "owner-turn --run <run> --step <step>"),
    (
        &[Owner],
        "clone --run <run> --step <step> [--prs <PRs>] [--branch <branch>]",
    ),
    (
        &[Owner],
        "ci-wait --run <run> --pr <PR> --head <commit> [--step <step>] [--start] [--ended]",
    ),
    (
        &[Owner],
        "checks red --dir <step-dir> --round <n> --pr <PR> --head <commit>",
    ),
    (
        &[Owner],
        "checks red --dir <step-dir> --round <n> --project <project> --branch <branch> --head <commit>",
    ),
    (&[], "checks red --dir <step-dir> --round <n> --ci <file>"),
    (&[Owner], "round --run <run> --step <step> [--prs <PRs>]"),
    (
        &[Owner],
        "check-worker --kind findings --file <file> --counts <blocking>,<not-blocking> [--run <run> --step <step>]",
    ),
    (
        &[Owner],
        "check-worker --kind answers --run <run> --step <step> --file <answers> --findings <findings-file> --fixed <n> --disputed <n> --later <n> [--decisions <file>] [--prs <PRs>]",
    ),
    (
        &[],
        "check-worker --kind compiled --dir <step-dir> --round <n>",
    ),
    (
        &[Owner],
        "check-worker --kind checked --file <file-of-the-reviewer> --findings <findings-file> --blocking <n> --not-blocking <n> [--only <numbers>] [--run <run> --step <step>]",
    ),
    (
        &[Owner],
        "merge-target --run <run> --step <step> --round <n> --pr <PR> --clone <clone>",
    ),
    (
        &[Owner],
        "resolution --run <run> --step <step> --round <n> --prs <PRs>",
    ),
    (
        &[Owner],
        "rows --clone <clone> [--run <run> --step <step>] <path>...",
    ),
    (
        &[Owner],
        "log --run <run> --step <step> --phase <phase> --text <text>",
    ),
    (&[Owner], "wait --run <run> --step <step> --job <job>"),
    (&[Owner], "view --run <run> --step <step>"),
    (
        &[Owner, Session],
        "approvals read --run <run> --pr <PR> --head <commit>",
    ),
    (
        &[Owner],
        "review-first --run <run> --step <step> --request <id> --answer <file> [--clone <clone>]...",
    ),
    (
        &[Owner, Session],
        "review-first --run <run> --step <step> [--prs <PRs>] [--clone <clone>]... [--pr-text <file>]... [--target <branch>]... [--spent <reviewer>]...",
    ),
    (
        &[Session],
        "start-run --scratch <dir> --epic <epic> --session <n> --protocol <n> [--session-id <id> --loop <dir>] [--transcript <file>] [--limit <n>/<since>]",
    ),
    (&[Session], "session --run <run>"),
    (&[Session], "session --run <run> --rest"),
    (&[Session], "grand-review --run <run> [--lost <launch>]..."),
    (&[Session], "grand-check --run <run> [--lost <launch>]..."),
    (&[Session], "grand-resolve --run <run> [--lost <launch>]..."),
    (
        &[Session],
        "epic-snapshot --run <run> --cycle <n> --without <issue> '<why>'",
    ),
    (
        &[Session],
        "session --run <run> --started <request> --agent <agent-id>",
    ),
    (
        &[Session],
        "session --run <run> --failed <request> --why <what-the-host-answered>",
    ),
    (
        &[Session],
        "session --run <run> --declined <action> --call <verb-or-tool> --why <what-the-host-answered> [--word <w-or-q>] [--holds <steps>]",
    ),
    (&[Session], "session --run <run> --done <result>"),
    (&[Session], "session --run <run> --host wakes|waits"),
    (
        &[Session],
        "draft --run <run> --file <file> [--blockers <file>] [--no-skill-steps]",
    ),
    (&[Session], "show --run <run>"),
    (
        &[Session],
        "split --run <run> --step <step> --project <project> --title <title> --body-file <file>",
    ),
    (&[Session], "split-start --run <run> --step <step>"),
    (
        &[Session],
        "add --run <run> --step <step> --kind issue|skill|person|chore|reformat [--issue <issue>] [--blocked-by <steps>] [--merge-after <steps>] [--note <note>] [--first]",
    ),
    (&[Session], "set --run <run> <step> <column>=<value>..."),
    (
        &[Session],
        "step --run <run> start|review|agreed|merged|close|give-up|drop <step>",
    ),
    (
        &[Session],
        "step --run <run> already-done|done <step> <PR-or-why>",
    ),
    (
        &[Session],
        "step --run <run> done <step> --answer <question>",
    ),
    (
        &[Session],
        "shared-note --run <run> --name <name> --file <file> [--steps <steps>]",
    ),
    (
        &[Session],
        "shared-note --run <run> --name <name> --steps <steps> [--off]",
    ),
    (
        &[Session],
        "shared-note --run <run> --name <name> --open [--off]",
    ),
    (&[Session], "shared-note --run <run> --gather"),
    (&[Session], "next --run <run>"),
    (
        &[Session],
        "deadline --run <run> --step <step> [--minutes <n>] [--ci]",
    ),
    (&[Session], "deadline --run <run> --step <step> --late"),
    (&[Session], "record --run <run> --step <step>"),
    (
        &[Session],
        "record --run <run> --step <step> --reply <file> [--check]",
    ),
    (&[Session], "skill-record --run <run> --step <step>"),
    (
        &[Session],
        "land --run <run> --step <step> [--prs <PRs> --heads <commits>] [--check]",
    ),
    (
        &[Session],
        "land-record --run <run> --step <step> --file <output>",
    ),
    (
        &[Session],
        "post-merge --run <run> --project <project> --commit <commit> [--reported <issue-or-anomaly>]",
    ),
    (&[Session], "recover --run <run> [--confirmed <question>]"),
    (&[Session], "stop-jobs --run <run> [--step <step>]"),
    (&[Session], "agent-id --run <run> --step <step>"),
    (&[Session], "agent-id --loop <dir>"),
    (&[Session], "reviewers"),
    (&[Session], "reviewers --run <run> [--replace-account]"),
    (&[Session], "continuation --run <run> --file <file>"),
    (&[Session], "continuation-read --run <run> [--file <file>]"),
    (
        &[Session],
        "continuation-mark --run <run> --entry <n> --begun",
    ),
    (
        &[Session],
        "continuation-mark --run <run> --entry <n> --done <how>",
    ),
    (&[Session], "inbox --run <run> [--done <ids>]"),
    (
        &[Session],
        "waiting-add --run <run> --kind question --lift <PR> --why <why> [--holds <steps>] [--reference <question>]",
    ),
    (
        &[Session],
        "waiting-add --run <run> --kind question --wall <wall> --why <why> [--holds <steps>]",
    ),
    (
        &[Session],
        "settle-alone --run <run> --question <q> --decision <what> --why <why>",
    ),
    (
        &[Session],
        "settle-alone --run <run> --question <q> --give-up --why <why>",
    ),
    (
        &[Session],
        "settle-alone --run <run> --step <step> --asked <what> --decision <what> --why <why>",
    ),
    (
        &[Session],
        "settle-alone --run <run> --step <step> --asked <what> --give-up --why <why>",
    ),
    (
        &[Session],
        "waiting-add --run <run> --kind approval|decision|person --reference <PR-issue-or-step> --why <why> [--holds <steps>]",
    ),
    (
        &[Session],
        "waiting-add --run <run> --kind author --reference <PR> --why <why> --holds <steps>",
    ),
    (&[Session], "waiting-check --run <run>"),
    (&[Session], "waiting-show --run <run>"),
    (
        &[Session],
        "round-post --run <run> --step <step> --file <file> --pr <PR> --answered <q> [--comment <id>]",
    ),
    (
        &[Session],
        "round-post --run <run> --step <step> --file <file> --pr <PR> --answered <q> --again",
    ),
    (
        &[Session],
        "waiting-settle --run <run> --reference <reference> [--lift <PR>]",
    ),
    (
        &[Session],
        "waiting-settle --run <run> --reference <reference> --withdrawn <why>",
    ),
    (
        &[Owner, Session],
        "clean --run <run> --step <step> [--prs <PRs>]",
    ),
    (&[Session], "settle-merged --run <run> --step <step>"),
    (
        &[Session],
        "found --run <run> --kind bug --step <step> --project <project> --title <title> --body-file <file> --against <step-or-none> [--issue <n>] [--name <step>] [--labels <labels>] [--blocked-by <steps>] [--merge-after <steps>] [--commit <commit>]",
    ),
    (
        &[Session],
        "found --run <run> --kind work --step <step> --project <project> --title <title> --body-file <file> --against <step-or-none> [--issue <n>] [--name <step>] [--labels <labels>] [--blocked-by <steps>] [--merge-after <steps>]",
    ),
    (
        &[Session],
        "found --run <run> --kind work --outside --step <step> --project <project> --title <title> --body-file <file> --against none [--issue <n>] [--labels <labels>]",
    ),
    (
        &[Session],
        "found --run <run> --kind person --step <step> --project <project> --title <title> --body-file <file> --against <step-or-none> [--holds <steps>] [--issue <n>] [--name <step>] [--labels <labels>] [--blocked-by <steps>] [--merge-after <steps>]",
    ),
    (
        &[Session],
        "brief --run <run> --work <q> --role <role> --template <file> [--number <n>] [--context-file <file>] [--set <key=value>]",
    ),
    (
        &[],
        "brief --run <run> --step <step> --role <role> --template <file> [--why <why>] [--number <n>] [--context-file <file>] [--findings-file <file>] [--set <key=value>] [--size <size>] [--reviewer <cli>]",
    ),
    (
        &[Session],
        "review-cli --run <run> --work <q> --cli <cli> --role review --brief <file> --round <n> --attempt <n> --inputs <files>",
    ),
    (
        &[],
        "review-cli --run <run> --step <step> --cli <cli> --role <role> --brief <file> --clone <clone> --round <round> --attempt <n> --prs <PRs> [--findings <file>] [--answers <file>] [--before <commits>] [--only <numbers>] [--for <cli>] [--thread <file>] [--paths <paths>] [--post <PR>]",
    ),
    (
        &[Session],
        "work-round --run <run> --work <q> --round <n> --reviewers <clis> [--rule <all-or-all-but-one-or-majority>] [--cap-rule]",
    ),
    (&[Session], "found-sorted --run <run> --step <step>"),
    (&[Session], "file-older --run <run>"),
    (
        &[Session],
        "file-older --run <run> --step <step> [--looked <file>] [--gone <PR>]...",
    ),
    (&[Session], "move --run <run> --step <step> [--to <epic>]"),
    (&[Session], "reopen --run <run> --person <step>"),
    (
        &[Session],
        "anomaly --run <run> --what <what> --where <where> --instead <what-you-did> [--by <agent>] [--step <step>] [--blocking] [--private]",
    ),
    (
        &[Session],
        "anomaly --run <run> --entry <entry> --filed <issue-or-why-none>",
    ),
    (&[Session], "anomaly --run <run> --open"),
    (
        &[Session],
        "rule --epic <epic> --scope <scope> --question <question> [--date <date>] [--file <file>]",
    ),
    (
        &[Session],
        "parallel --run <run> --project <project> --n <n>",
    ),
    (&[Session], "tripwire --run <run> [--set <dollars>]"),
    (&[Session], "table --run <run> [--all]"),
    (
        &[Session],
        "checkpoint --run <run> [--note <note>] [--late] [--epic-closed]",
    ),
    (&[Session], "finish --run <run> --file <summary>"),
    (&[Skill], "reports --step-dir <step-dir>"),
    (
        &[Skill],
        "reports --step-dir <step-dir> --project <project>",
    ),
    (
        &[Skill],
        "reports --step-dir <step-dir> --wait <targets-or-none>",
    ),
    (
        &[Skill],
        "reports --step-dir <step-dir> --answered <target>",
    ),
    (
        &[Skill, Session],
        "reports --step-dir <step-dir> --relayed <target> --file <file>",
    ),
];
