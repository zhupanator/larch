//! The baseline of a first review under protocol 2 (#9797): what the owner
//! and the session of one step ask of their host, from the step's start to
//! its recorded merge, where the review finds nothing, where it has a finding
//! and where it is cut off. Each case's calls are listed in
//! `fixtures/baseline/`, one kind a line, for a later procedure to be
//! compared with by [`difference`]. That baseline stays as it was measured.
//! `fixtures/review-first/` lists what `review-first` (#9799) adds to each
//! case and saves in it.
//!
//! `session.md` gives the session's measure of its own context no count, so
//! the schedule is fixed here: one scheduler pass ([`pass`]) a state change,
//! before the owner's start and after each recorded hand-back.
#[cfg(test)]
pub mod baseline_tests {
    use super::super::{
        super::{super::bindings::bgjob_registry_root, left_jobs::left_jobs_tests::leave, names},
        coverage::spawn_in_test,
        harness::Harness,
        host_calls::{Caller, Form, Tally, difference, table, tally},
        panel::Call,
        play::{Counts, Owner, Session},
        rounds::{check, compile, context_at, fix, reserve, settle},
        scenario_a::at_context,
        scenario_g::{late, progressed},
        served::{default_green, serve},
    };
    use larch_core::implement_epic::{
        advance,
        forge::ForgeKind,
        table::{Step, StepKind},
    };
    use std::{
        collections::{BTreeMap, BTreeSet},
        fs,
        sync::OnceLock,
        thread,
    };

    const FORGES: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];

    /// What the owner does from its PR's green head to its agreement.
    type Course = fn(&Owner, &str) -> (String, Counts);

    /// Step `s1` from its owner's start to its recorded merge on `course`.
    fn step(kind: ForgeKind, course: Course) -> Harness {
        step_by(kind, course, false)
    }

    /// [`step`], its session and owners calling by handle where `by_handle`.
    fn step_by(kind: ForgeKind, course: Course, by_handle: bool) -> Harness {
        opened(kind, by_handle, |owner, head| {
            context(owner);
            owner.green(head);
            let (head, counts) = course(owner, head);
            round_count(owner, counts.rounds);
            owner.land(&head, &counts);
            owner.session.harness.acting(Caller::Session);
            let recorded = owner.session.record_handback("s1");
            assert_eq!(recorded.last().map(String::as_str), Some("next merged"));
        })
    }

    /// Step `s1` from its owner's start to its open PR, then `rest`, which
    /// gets the owner and the PR's head and ends with the merge recorded.
    pub fn opened(kind: ForgeKind, by_handle: bool, rest: impl FnOnce(&Owner, &str)) -> Harness {
        let harness = Harness::new(kind);
        harness.by_handle.set(by_handle);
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
        rest(&owner, &head);
        pass(&session);
        harness.finish();
        harness
    }

    /// The owner transfers its push (#9828), and the session takes the step
    /// through CI and the first review and records what that came to.
    pub fn advanced(owner: &Owner, head: &str) {
        handed_over(owner, head);
        let session = owner.session;
        session.verb("advance", &["--step", "s1", "--job", "advance-1"]);
        let line = "advanced s1: run `record --step s1`";
        assert_eq!(session.verb("watch", &[]), [line]);
        session.verb("record", &["--step", "s1"]);
        session.checkpoint();
    }

    /// The owner transfers its push, and the session is to advance it.
    pub fn handed_over(owner: &Owner, head: &str) {
        let (session, pr) = (owner.session, owner.pr);
        context_at(owner, 160_000);
        owner.verb("context", &[]);
        let headings = advance::HEADINGS.map(|heading| format!("## {heading}\nnone\n"));
        owner.write("evidence.md", &headings.concat());
        let file = session.step_dir("s1").join("evidence.md");
        let file = file.display().to_string();
        let said = owner.verb("transfer", &["--prs", pr, "--heads", head, "--file", &file]);
        assert!(said[0].starts_with("transfer 160"), "{said:?}");
        owner.write("handback.md", &format!(
            "step: s1\nverdict: more\nmr: {pr}\nhead: {head}\nmerged: -\nlanding: -\napprovals: none\ndone_by: -\nred_after: 0\nrisk: -\nreviewers: -\ncontested: 0\nsettled: -\nrounds: 0\nblocking: -\nother: -\ncapped: 0\ndecided_alone: 0\nescalate: none\nfound: none\nnext: first review\nleft: none\n"
        ));
        session.harness.acting(Caller::Session);
        session.record_handback("s1");
        returned(session.harness, "s1");
        assert_eq!(pass(session), ["advance s1", "go"]);
    }

    /// A step whose owner transfers its push, with a clean first review: the
    /// session lands it, with no other owner.
    fn transferred(kind: ForgeKind) -> Harness {
        opened(kind, false, |owner, head| {
            let (session, pr) = (owner.session, owner.pr);
            advanced(owner, head);
            assert_eq!(pass(session), ["land s1", "go"]);
            let landed = session.verb("land", &["--step", "s1", "--prs", pr, "--heads", head]);
            let file = session.step_dir("s1").join("land-1.out");
            fs::write(&file, landed.join("\n") + "\n").expect("output");
            let file = file.display().to_string();
            let recorded = session.verb("land-record", &["--step", "s1", "--file", &file]);
            let landed = recorded
                .iter()
                .find_map(|line| line.strip_prefix("landed "));
            let (project, commit) = landed
                .and_then(|line| line.split_once(' '))
                .expect("landed");
            default_green(session.harness, project, commit);
            session.verb("post-merge", &["--project", project, "--commit", commit]);
            session.verb("clean", &["--step", "s1"]);
            session.checkpoint();
        })
    }

    /// The Agent call of `step`'s first owner has ended, by Claude Code's record.
    fn returned(harness: &Harness, step: &str) {
        let dir = harness.transcript.with_extension("").join("subagents");
        let meta = dir.join(format!("agent-{step}.meta.json"));
        let text = fs::read_to_string(&meta).expect("meta");
        let mut value: serde_json::Value = serde_json::from_str(&text).expect("json");
        value["finished"] = serde_json::Value::Bool(true);
        fs::write(&meta, value.to_string()).expect("meta");
        // Only an agent that started after its brief is that brief's.
        let log = dir.join(format!("agent-{step}.jsonl"));
        let text = fs::read_to_string(&log).expect("transcript");
        let now = jiff::Timestamp::now().to_string();
        fs::write(&log, text.replace("2026-01-01T00:02:00Z", &now)).expect("transcript");
    }

    /// One scheduler pass of the session: the waiting list, `next`, whose
    /// lines it gives, and the session's own context.
    pub fn pass(session: &Session) -> Vec<String> {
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

    /// The review to its answers as the baseline's owner had it: its own
    /// record of the panel, round, briefs, clones, job and log line.
    fn by_hand(owner: &Owner) -> String {
        assert_eq!(owner.verb("panel", &[]), ["panel codex sonnet"]);
        let round = reserve(owner, "round-review");
        let end = owner.panel("review", (&round, &round), &["codex", "sonnet"], &[]);
        owner.log("review", "1 ran codex,sonnet failed -");
        end
    }

    /// The same by `review-first`.
    fn by_first(owner: &Owner) -> String {
        owner.first_review(&[])
    }

    /// Nothing is found.
    fn clean(owner: &Owner, head: &str) -> (String, Counts) {
        nothing_found(owner, head)
    }

    fn clean_first(owner: &Owner, head: &str) -> (String, Counts) {
        let reviewers = owner.first_review_clean(head);
        (head.to_owned(), Counts::clean(reviewers))
    }

    fn nothing_found(owner: &Owner, head: &str) -> (String, Counts) {
        let end = by_hand(owner);
        context(owner);
        let reviewers = owner.close_clean(head, "1", end);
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
        one_found(owner, head, false)
    }

    fn finding_first(owner: &Owner, head: &str) -> (String, Counts) {
        one_found(owner, head, true)
    }

    /// Codex's next call has the one finding.
    pub fn finds_one(harness: &Harness) {
        harness.panel.script(
            "codex",
            &[Call::Says(
                "## 1. blocking: the parser drops a line\ns1.txt:1\nit drops the last line\nFix: keep the last line\nblocking: 1   not blocking: 0",
            )],
        );
    }

    fn one_found(owner: &Owner, head: &str, first: bool) -> (String, Counts) {
        finds_one(owner.session.harness);
        let end = if first {
            by_first(owner)
        } else {
            by_hand(owner)
        };
        assert_eq!(end, "answered 1 ran codex,sonnet failed -");
        one_settled(owner, head, first)
    }

    /// Round 1's one finding from its triage to its settled check, the round's
    /// own command having logged its lines where `first`.
    pub fn one_settled(owner: &Owner, head: &str, first: bool) -> (String, Counts) {
        context(owner);
        owner.write(
            "triage-1.md",
            &format!(
                "heads: {head}\nreviewers: codex sonnet\n## 1. accepted: the parser drops a line\nraised: codex-1\nseverity: blocking\nfix 1a (codex-1): keep the last line\nwhy: it drops a line\n"
            ),
        );
        owner.post("triage-1.md");
        if !first {
            owner.log("triage", "1 accepted 1 contested 0");
        }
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
        if !first {
            owner.log("review", "2 ran codex failed -");
        }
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
        let harness = owner.session.harness;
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
        succeeded(owner, head, "review-1");
        let end = owner.panel_of("review", &round, &calls, &[]);
        after_the_cut(owner, head, end)
    }

    /// The same cut in the job of `review-first`: the successor's first call
    /// gives what the job left, its second starts the job that asks Sonnet.
    fn interrupted_first(owner: &Owner, head: &str) -> (String, Counts) {
        let harness = owner.session.harness;
        harness.cut_next_review();
        let started = owner.verb("review-first", &["--prs", owner.pr]);
        let wait = started.last().expect("a wait line");
        assert!(wait.starts_with("wait first-1-1\t"), "{started:?}");
        harness.waited("review-first", 1);
        succeeded(owner, head, "first-1-1");
        let argv = ["review-first", "--run", &owner.session.run, "--step", "s1"];
        let ended = harness.run(&argv).expect("the cut job's end");
        assert_ne!(ended.code, 0, "{:?}", ended.lines);
        let last = ended.lines.last().expect("a last line");
        assert!(last.starts_with("again: "), "{:?}", ended.lines);
        let done = owner.review_first(&[]);
        harness.recovering(false);
        let reviewers = owner.finished_clean(&done, head);
        (head.to_owned(), Counts::clean(reviewers))
    }

    /// The review ended after the cut: nothing is left of it.
    fn after_the_cut(owner: &Owner, head: &str, end: String) -> (String, Counts) {
        assert_eq!(end, "answered 1 ran codex,sonnet failed -");
        owner.session.harness.recovering(false);
        owner.log("review", "1 ran codex,sonnet failed -");
        context(owner);
        let reviewers = owner.close_clean(head, "1", end);
        (head.to_owned(), Counts::clean(reviewers))
    }

    /// The owner, whose review's `job` was cut off, goes quiet and is stopped,
    /// and its successor starts. What follows is recovery.
    fn succeeded(owner: &Owner, head: &str, job: &str) {
        let (session, harness) = (owner.session, owner.session.harness);
        let _left = leave(&session.step_dir("s1"), &bgjob_registry_root(), job);
        progressed(session, "s1");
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
            Some(format!("stopped s1 {job}").as_str())
        );
        assert_eq!(pass(session), ["start s1 issue", "go"]);
        assert_eq!(session.start_successor("s1", "stale"), "s1 own 2");
        harness.acting(Caller::Owner);
    }

    /// A fixture's lines, its comments left out.
    fn listed(text: &str) -> String {
        text.lines()
            .filter(|line| !line.starts_with('#'))
            .flat_map(|line| [line, "\n"])
            .collect()
    }

    /// The calls of `listings` together, the first of them whole and each other
    /// one what a later procedure adds and saves.
    fn summed(listings: &[&str]) -> BTreeMap<String, i64> {
        let mut calls = BTreeMap::new();
        for listing in listings {
            let mut own = BTreeSet::new();
            for line in listed(listing).lines() {
                let (times, call) = line.split_once(' ').expect("a call");
                assert!(own.insert(call.to_owned()), "twice in a listing: {call}");
                *calls.entry(call.to_owned()).or_default() += times.parse::<i64>().expect("times");
            }
        }
        calls.retain(|_, times| *times != 0);
        calls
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

    /// What one run of a step did.
    struct Seen {
        calls: Tally,
        /// How many calls of a reviewer CLI it made.
        asked: usize,
        judged: usize,
        given: Vec<String>,
        /// The step's state, PR, rounds and blocking findings, and how many
        /// rows wait and were found.
        end: String,
        /// How many of its calls were made by handle.
        by_handle: usize,
    }

    fn seen(kind: ForgeKind, course: Course) -> Seen {
        seen_in(&step(kind, course))
    }

    fn seen_in(harness: &Harness) -> Seen {
        let (table, waiting, found) = harness.synced().expect("a sync");
        let row = table.get("s1").expect("s1");
        let end = (&row.state, &row.mr, &row.rounds, &row.blocking);
        Seen {
            calls: tally(&harness.host_calls()),
            asked: harness.panel.reads().len(),
            judged: judgments(harness),
            given: given(harness),
            end: format!("{end:?} {} {}", waiting.len(), found.len()),
            by_handle: harness.talk.get()[0].calls,
        }
    }

    /// The runs of one course on both forges, each made once in this process
    /// and shared by the tests that read it.
    struct Runs(Course, [OnceLock<Seen>; 2]);

    impl Runs {
        const fn of(course: Course) -> Self {
            Self(course, [const { OnceLock::new() }; 2])
        }

        fn on(&self, kind: ForgeKind) -> &Seen {
            let slot = match kind {
                ForgeKind::GitHub => 0,
                ForgeKind::GitLab => 1,
            };
            self.1[slot].get_or_init(|| seen(kind, self.0))
        }
    }

    /// The instructions that a step with a clean first review is given.
    const CLEAN_GIVEN: [&str; 5] = [
        "own delivered own's brief 1",
        "own named docs/implement-epic.md 1",
        "review delivered codex's brief 1",
        "review delivered sonnet's brief 1",
        "session delivered session.md 1",
    ];

    /// How such a step ends, [`Seen::end`].
    fn clean_end(kind: ForgeKind) -> String {
        let n = names(kind);
        format!("(Merged, [\"{}{}7\"], 1, 0) 0 0", n.app, n.change)
    }

    static CLEAN: Runs = Runs::of(clean);
    static FINDING: Runs = Runs::of(finding);
    static INTERRUPTED: Runs = Runs::of(interrupted);
    static CLEAN_FIRST: Runs = Runs::of(clean_first);
    static FINDING_FIRST: Runs = Runs::of(finding_first);
    static INTERRUPTED_FIRST: Runs = Runs::of(interrupted_first);

    /// `test` on both forges, side by side.
    fn on_both(test: impl Fn(ForgeKind) + Sync) {
        thread::scope(|scope| {
            for kind in FORGES {
                let test = &test;
                spawn_in_test(scope, move || test(kind));
            }
        });
    }

    /// `course` on both forges: its host calls, then, apart from them, its
    /// reviewer CLI calls, the owner's judgments and the instructions given.
    fn case(course: &Runs, calls: &str, (asked, judged): (usize, usize), briefs: &[&str]) {
        on_both(|kind| {
            let seen = course.on(kind);
            assert_eq!(table(&seen.calls), listed(calls));
            assert_eq!(seen.asked, asked, "reviewer calls");
            assert_eq!(seen.judged, judged, "judgments");
            assert_eq!(seen.given, briefs);
        });
    }

    /// #9799: what `review-first` changes in a case is its calls alone. The
    /// panel, the judgments and the instructions given stay the same.
    fn review_first(before: &Runs, after: &Runs, listing: &str) {
        on_both(|kind| {
            let (before, after) = (before.on(kind), after.on(kind));
            let changed = difference(&before.calls, &after.calls);
            assert_eq!(changed.join("\n") + "\n", listed(listing));
            assert_eq!(before.asked, after.asked);
            assert_eq!(before.judged, after.judged);
            assert_eq!(before.given, after.given);
        });
    }

    #[test]
    fn a_clean_first_review_makes_the_listed_calls_on_both_forges() {
        case(
            &CLEAN,
            include_str!("fixtures/baseline/clean.txt"),
            (2, 0),
            &CLEAN_GIVEN,
        );
    }

    #[test]
    fn a_first_review_with_a_finding_makes_the_listed_calls_on_both_forges() {
        case(
            &FINDING,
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
            &INTERRUPTED,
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

    /// #9828: against [`CLEAN_FIRST`] the owner makes fewer calls and the
    /// session more; the panel, what each agent gets and the end stay the same.
    /// The test after this one makes that course, so here it isn't made again.
    #[test]
    fn a_transferred_clean_step_changes_the_listed_calls_on_both_forges() {
        on_both(|kind| {
            let seen = seen_in(&transferred(kind));
            let before = [
                include_str!("fixtures/baseline/clean.txt"),
                include_str!("fixtures/review-first/clean.txt"),
            ];
            let changed = include_str!("fixtures/transferred/clean.txt");
            assert_eq!(
                summed(&[&table(&seen.calls)]),
                summed(&[before[0], before[1], changed])
            );
            assert_eq!(seen.asked, 2);
            assert_eq!(seen.given, CLEAN_GIVEN);
            assert_eq!(seen.end, clean_end(kind));
        });
    }

    #[test]
    fn review_first_changes_the_listed_calls_of_a_clean_review_on_both_forges() {
        let listing = include_str!("fixtures/review-first/clean.txt");
        review_first(&CLEAN, &CLEAN_FIRST, listing);
        for kind in FORGES {
            assert_eq!(CLEAN_FIRST.on(kind).end, clean_end(kind));
        }
    }

    #[test]
    fn review_first_changes_the_listed_calls_of_a_finding_on_both_forges() {
        let listing = include_str!("fixtures/review-first/finding.txt");
        review_first(&FINDING, &FINDING_FIRST, listing);
    }

    #[test]
    fn review_first_changes_the_listed_calls_of_an_interrupted_review_on_both_forges() {
        let listing = include_str!("fixtures/review-first/interrupted.txt");
        review_first(&INTERRUPTED, &INTERRUPTED_FIRST, listing);
    }

    /// #10050, acceptance 1: by handle, the clean, disputed and interrupted
    /// cases make the same calls, reviews and judgments and end in the same
    /// state as with the explicit arguments. Run with `--nocapture` to read
    /// what the calls took each way, and what the waits for the owner's jobs
    /// did before `wait` answered with their output.
    fn by_handle_ends_as_the_explicit(explicit: &Runs) {
        on_both(|kind| {
            let short = step_by(kind, explicit.0, true);
            let (plain, seen) = (explicit.on(kind), seen_in(&short));
            assert_eq!(table(&plain.calls), table(&seen.calls));
            assert_eq!(plain.asked, seen.asked);
            assert_eq!(plain.judged, seen.judged);
            assert_eq!(plain.given, seen.given);
            assert_eq!(plain.end, seen.end);
            let [before, after] = short.talk.get();
            eprintln!("explicit {before:?}\nby handle {after:?}");
            assert!(after.typed < before.typed && after.answered <= before.answered);
            assert_eq!(plain.by_handle, 0);
            let [before, after] = short.waits.get();
            eprintln!("wait and read {before:?}\nanswered wait {after:?}");
            // Before, the owner read what its brief let it read, no more.
            let calls = short.host_calls();
            let reads = calls
                .iter()
                .filter(|call| (call.caller, call.form) == (Caller::Owner, Form::Read))
                .count();
            assert!(reads > 0 && before.calls == after.calls + reads);
            // Characters answered may rise: the wait for `review-first`'s
            // job gives its output, which the owner never read before.
            assert!(after.typed < before.typed);
        });
    }

    #[test]
    fn calls_by_handle_end_a_clean_review_as_the_explicit_ones_on_both_forges() {
        by_handle_ends_as_the_explicit(&CLEAN_FIRST);
    }

    #[test]
    fn calls_by_handle_end_a_finding_as_the_explicit_ones_on_both_forges() {
        by_handle_ends_as_the_explicit(&FINDING_FIRST);
    }

    #[test]
    fn calls_by_handle_end_an_interrupted_review_as_the_explicit_ones_on_both_forges() {
        by_handle_ends_as_the_explicit(&INTERRUPTED_FIRST);
    }

    /// Acceptance 3: one more owner command shows, with what it was for,
    /// while the panel is asked the same.
    #[test]
    fn a_redundant_owner_command_changes_the_count_alone() {
        let kind = ForgeKind::GitHub;
        let (before, after) = (CLEAN.on(kind), seen(kind, clean_with_one_more));
        assert_eq!(
            difference(&before.calls, &after.calls),
            ["+1 owner preparation command context"]
        );
        assert_eq!(before.asked, after.asked);
    }
}
