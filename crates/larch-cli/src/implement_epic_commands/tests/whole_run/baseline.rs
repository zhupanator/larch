//! The baseline of a first review under protocol 2 (#9797): what the owner
//! and the session of one step ask of their host, from the step's start to
//! its recorded merge, where the review finds nothing, where it has a finding
//! and where it is cut off. Each case's calls are listed in
//! `fixtures/baseline/`, one kind a line, for a later procedure to be
//! compared with by [`difference`].
//!
//! `session.md` gives the session's measure of its own context no count, so
//! the schedule is fixed here: one scheduler pass ([`pass`]) a state change,
//! before the owner's start and after each recorded hand-back.
#[cfg(test)]
mod baseline_tests {
    use super::super::{
        super::{super::bindings::bgjob_registry_root, left_jobs::left_jobs_tests::leave, names},
        harness::Harness,
        host_calls::{Caller, Tally, difference, table, tally},
        panel::Call,
        play::{Counts, Owner, Session},
        rounds::{check, compile, context_at, fix, reserve, settle},
        scenario_a::at_context,
        scenario_g::late,
        served::serve,
    };
    use larch_core::implement_epic::{
        forge::ForgeKind,
        table::{Step, StepKind},
    };
    use std::{
        fs,
        time::{Duration, SystemTime},
    };

    const FORGES: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];

    /// What the owner does from its PR's green head to its agreement.
    type Course = fn(&Owner, &str) -> (String, Counts);

    /// Step `s1` from its owner's start to its recorded merge on `course`.
    fn step(kind: ForgeKind, course: Course) -> Harness {
        let harness = Harness::new(kind);
        let n = names(kind);
        serve(&harness, n.app);
        let issue = harness.child(n.app, 5);
        harness.plan(vec![Step::new("s1", StepKind::Issue, Some(&issue))]);
        harness.loop_start(None).expect("loop-start");
        let (run, _) = harness.start_session(1);
        let session = Session {
            harness: &harness,
            run,
        };
        at_context(&harness, 1, 100_000);
        harness.count_host_calls();
        assert_eq!(pass(&session), ["start s1 issue", "go"]);
        session.start_owner("s1");
        let pr = format!("{}{}7", n.app, n.change);
        let owner = Owner {
            session: &session,
            step: "s1",
            pr: &pr,
        };
        harness.acting(Caller::Owner);
        let head = owner.open(&issue);
        context(&owner);
        owner.green(&head);
        let (head, counts) = course(&owner, &head);
        round_count(&owner, counts.rounds);
        owner.land(&head, &counts);
        harness.acting(Caller::Session);
        let recorded = session.record_handback("s1");
        assert_eq!(recorded.last().map(String::as_str), Some("next merged"));
        pass(&session);
        harness.finish();
        harness
    }

    /// One scheduler pass of the session: the waiting list, `next`, whose
    /// lines it gives, and the session's own context.
    fn pass(session: &Session) -> Vec<String> {
        session.verb("waiting-check", &[]);
        let next = session.next();
        session.verb("context", &["--description", "session 1", "--driver"]);
        next
    }

    /// The owner reads the names and the number of its reviews, `rounds` so
    /// far, before a hand-back.
    fn round_count(owner: &Owner, rounds: u32) {
        let counted = owner.verb("round-count", &["--prs", owner.pr]);
        let reviews = format!("reviews {rounds} of 3");
        assert!(
            counted.iter().any(|line| line.starts_with(&reviews)),
            "{counted:?}"
        );
    }

    /// The owner reads its context, as after its first push and before each
    /// triage and each fix.
    fn context(owner: &Owner) {
        context_at(owner, 100_000);
        owner.verb("context", &[]);
    }

    /// Nothing is found.
    fn clean(owner: &Owner, head: &str) -> (String, Counts) {
        assert_eq!(owner.verb("panel", &[]), ["panel codex sonnet"]);
        let round = reserve(owner, "round-review");
        let end = owner.panel("review", (&round, &round), &["codex", "sonnet"], &[]);
        context(owner);
        let reviewers = owner.close_clean(head, &round, end);
        (head.to_owned(), Counts::clean(reviewers))
    }

    /// [`clean`], the owner reading its context once more than it needs.
    fn clean_with_one_more(owner: &Owner, head: &str) -> (String, Counts) {
        context(owner);
        clean(owner, head)
    }

    /// Codex finds one thing, which the owner accepts and fixes and Codex
    /// checks.
    fn finding(owner: &Owner, head: &str) -> (String, Counts) {
        let panel = &owner.session.harness.panel;
        panel.script(
            "codex",
            &[Call::Says(
                "## 1. blocking: the parser drops a line\ns1.txt:1\nit drops the last line\nFix: keep the last line\nblocking: 1   not blocking: 0",
            )],
        );
        assert_eq!(owner.verb("panel", &[]), ["panel codex sonnet"]);
        let round = reserve(owner, "round-review");
        assert_eq!(
            owner.panel("review", (&round, &round), &["codex", "sonnet"], &[]),
            "answered 1 ran codex,sonnet failed -"
        );
        owner.log("review", "1 ran codex,sonnet failed -");
        context(owner);
        owner.write(
            "triage-1.md",
            &format!(
                "heads: {head}\nreviewers: codex sonnet\n## 1. accepted: the parser drops a line\nraised: codex-1\nseverity: blocking\nfix 1a (codex-1): keep the last line\nwhy: it drops a line\n"
            ),
        );
        owner.post("triage-1.md");
        owner.log("triage", "1 accepted 1 contested 0");
        assert_eq!(
            settle(owner, "1").last().map(String::as_str),
            Some("due compile")
        );
        compile(
            owner,
            "1",
            &format!(
                "heads: {head}\n## 1. blocking: the parser drops a line\ns1.txt:1\nit drops the last line\nFix 1a: keep the last line\nsettled: accepted\n"
            ),
            "1 blocking, 0 not blocking",
        );
        context(owner);
        let clones = owner.session.step_dir("s1").join("clones");
        let own = fs::read_dir(clones)
            .expect("clones")
            .map(|entry| entry.expect("clone").path())
            .min()
            .expect("the owner's clone");
        let fixed = fix(owner, &own, "1", &[1], "s1\nthe last line\n");
        check(
            owner,
            "1",
            "1",
            head,
            "settled: 1\nlater: none\nblocking: 0   not blocking: 0",
        );
        let counts = Counts {
            settled: "accepted 1 agreed 0 majority 0 tie 0 dropped 0".to_owned(),
            rounds: 2,
            blocking: 1,
            ..Counts::clean("review 1 codex sonnet, check 2 codex".to_owned())
        };
        (fixed, counts)
    }

    /// The review's job is cut off after Codex's answer and before Sonnet's,
    /// and the owner goes quiet past its deadline. The session asks it to
    /// stop, it hands back, and a successor runs the same command again, which
    /// asks Sonnet alone.
    fn interrupted(owner: &Owner, head: &str) -> (String, Counts) {
        let (session, harness) = (owner.session, owner.session.harness);
        assert_eq!(owner.verb("panel", &[]), ["panel codex sonnet"]);
        let round = reserve(owner, "round-review");
        let calls = owner.panel_calls("review", &round, &["codex", "sonnet"]);
        // The first job, whose one finished call is Codex's.
        harness.launched("review-panel", 1);
        let [_, brief, clone] = &calls[0];
        harness.in_job(|| {
            owner.verb(
                "review-cli",
                &[
                    "--cli",
                    "codex",
                    "--role",
                    "review",
                    "--round",
                    &round,
                    "--attempt",
                    "1",
                    "--brief",
                    brief,
                    "--clone",
                    clone,
                    "--prs",
                    owner.pr,
                    "--post",
                    owner.pr,
                ],
            )
        });
        let _left = leave(&session.step_dir("s1"), &bgjob_registry_root(), "review-1");
        // The watcher compares whole seconds, and all of the owner's work can
        // fall in the one its deadline was set in, which is no progress. Its
        // last log line is therefore a minute on.
        fs::File::options()
            .append(true)
            .open(session.step_dir("s1").join("log.md"))
            .and_then(|log| log.set_modified(SystemTime::now() + Duration::from_mins(1)))
            .expect("the owner's progress");
        harness.recovering(true);
        harness.acting(Caller::Session);
        // Two watches: the owner's last progress renews its deadline in the
        // first, and the second ends `late`.
        assert_eq!(late(session).0, "s1");
        let asked = session.verb("deadline", &["--step", "s1", "--late"]);
        assert!(asked[0].starts_with("stop s1 "), "{asked:?}");
        harness.message("stop");
        harness.acting(Caller::Owner);
        owner.log("note", "stopped: past my deadline, asked to stop");
        round_count(owner, 1);
        owner.write(
            "handback.md",
            &format!(
                "step: s1\nverdict: more\nmr: {}\nhead: {head}\nmerged: -\nlanding: -\napprovals: none\ndone_by: -\nred_after: 0\nrisk: -\nreviewers: -\ncontested: 0\nsettled: -\nrounds: 1\nblocking: -\nother: -\ncapped: 0\ndecided_alone: 0\nescalate: none\nfound: none\nnext: first review\nleft: the first review and the landing\n",
                owner.pr
            ),
        );
        harness.acting(Caller::Session);
        let recorded = session.record_handback("s1");
        assert_eq!(
            recorded.last().map(String::as_str),
            Some("stopped s1 review-1")
        );
        assert_eq!(pass(session), ["start s1 issue", "go"]);
        assert_eq!(session.start_successor("s1", "stale"), "s1 own 2");
        harness.acting(Caller::Owner);
        let end = owner.panel_of("review", &round, &calls, &[]);
        assert_eq!(end, "answered 1 ran codex,sonnet failed -");
        harness.recovering(false);
        context(owner);
        let reviewers = owner.close_clean(head, &round, end);
        (head.to_owned(), Counts::clean(reviewers))
    }

    /// A fixture's lines, its comments left out.
    fn listed(text: &str) -> String {
        text.lines()
            .filter(|line| !line.starts_with('#'))
            .flat_map(|line| [line, "\n"])
            .collect()
    }

    /// What the owner decided: each finding it triaged and each it answered.
    fn judgments(harness: &Harness) -> usize {
        let dir = harness.runs()[0].join("steps/s1");
        ["triage-1.md", "answers-1.md"]
            .iter()
            .filter_map(|name| fs::read_to_string(dir.join(name)).ok())
            .map(|text| text.lines().filter(|line| line.starts_with("## ")).count())
            .sum()
    }

    /// The instructions the run gave: `<role> <use> <source> <times>`. The
    /// sizes are left out, since no text of a brief is pinned here; run with
    /// `--nocapture` to read them.
    fn given(harness: &Harness) -> Vec<String> {
        let report = harness.deliveries().report();
        eprintln!("{report}");
        report
            .lines()
            .skip(1)
            .map(|line| line.split('\t').take(4).collect::<Vec<_>>().join(" "))
            .collect()
    }

    /// `course` on both forges: its host calls, then, apart from them, its
    /// reviewer CLI calls, the owner's judgments and the instructions given.
    fn case(course: Course, calls: &str, (asked, judged): (usize, usize), briefs: &[&str]) {
        for kind in FORGES {
            let harness = step(kind, course);
            assert_eq!(table(&tally(&harness.host_calls())), listed(calls));
            assert_eq!(harness.panel.reads().len(), asked, "reviewer calls");
            assert_eq!(judgments(&harness), judged, "judgments");
            assert_eq!(given(&harness), briefs);
        }
    }

    #[test]
    fn a_clean_first_review_makes_the_listed_calls_on_both_forges() {
        case(
            clean,
            include_str!("fixtures/baseline/clean.txt"),
            (2, 0),
            &[
                "own delivered own's brief 1",
                "own named docs/implement-epic.md 1",
                "review delivered codex's brief 1",
                "review delivered sonnet's brief 1",
                "session delivered session.md 1",
            ],
        );
    }

    #[test]
    fn a_first_review_with_a_finding_makes_the_listed_calls_on_both_forges() {
        case(
            finding,
            include_str!("fixtures/baseline/finding.txt"),
            (4, 2),
            &[
                "check delivered codex's brief 1",
                "own delivered own's brief 1",
                "own named docs/implement-epic.md 1",
                "review delivered codex's brief 1",
                "review delivered sonnet's brief 1",
                "session delivered session.md 1",
                "sort delivered sort.md 1",
            ],
        );
    }

    /// The successor's brief is a second delivery; Codex, which answered
    /// before the cut, is not asked again.
    #[test]
    fn an_interrupted_first_review_makes_the_listed_calls_on_both_forges() {
        case(
            interrupted,
            include_str!("fixtures/baseline/interrupted.txt"),
            (2, 0),
            &[
                "own delivered own's brief 2",
                "own named docs/implement-epic.md 2",
                "review delivered codex's brief 1",
                "review delivered sonnet's brief 1",
                "session delivered session.md 1",
            ],
        );
    }

    /// Acceptance 3: one more owner command shows, with what it was for,
    /// while the panel is asked the same.
    #[test]
    fn a_redundant_owner_command_changes_the_count_alone() {
        let kind = ForgeKind::GitHub;
        let (before, after) = (step(kind, clean), step(kind, clean_with_one_more));
        let count = |harness: &Harness| -> Tally { tally(&harness.host_calls()) };
        assert_eq!(
            difference(&count(&before), &count(&after)),
            ["+1 owner preparation command context"]
        );
        assert_eq!(before.panel.reads().len(), after.panel.reads().len());
    }
}
