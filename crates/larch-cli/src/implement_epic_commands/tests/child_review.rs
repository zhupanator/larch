//! A child's review from its search to its agreement by one command (#9738), its
//! owner and its reviewers scripted.
#[cfg(test)]
pub mod child_review_tests {
    use super::super::{
        check,
        child_panel::child_panel_tests::{Child, TEXT, commit, has, write},
        whole_run::panel::Call,
    };
    use crate::implement_epic_commands::{
        Outcome, ReviewFirstArgs, Verb, evidence_gate::TEST_DEMANDS,
        review_cli::sorting::UNCERTAIN_EXIT,
    };
    use larch_core::{
        implement_epic::ci::{Check, CheckState, Conclusion},
        review_engine::confirmed::{Demands, LeftToCi},
    };
    use larch_test_support::git;
    use std::{
        fs,
        panic::{AssertUnwindSafe, catch_unwind},
        path::PathBuf,
        sync::{Arc, atomic::Ordering},
    };

    const FINDING: &str = "### 1. The login is dropped\nat: src/auth.rs:1\nSituation: a second login\nExpected: it is kept\nActual: keep() drops it\nRules: none\nAssumption: none\nRepair: keep both\nread: src/auth.rs\nfindings: 1";
    pub const REPAIR: &str = "failure: the second login is dropped\nrequired: both logins are kept\nproof: log in twice\nevidence: code src/auth.rs:1: keep() takes one\n";

    /// A request as the command printed it.
    pub struct Request {
        pub id: String,
        pub evidence: PathBuf,
    }

    pub fn request(outcome: &Outcome) -> Request {
        let of = |label: &str| {
            let line = outcome.lines.iter().find_map(|it| it.strip_prefix(label));
            line.unwrap_or_else(|| panic!("no {label}in {:?}", outcome.lines))
                .to_owned()
        };
        assert!(of("accepts ").contains(&format!("--request {}", of("request "))));
        Request {
            id: of("request "),
            evidence: PathBuf::from(of("evidence ")),
        }
    }

    /// The name of the item that the one finding becomes.
    pub const ITEM: &str = "R1-B001";

    /// `items` as the owner's answer to `asks`.
    pub fn ours(asks: &Request, items: &str) -> String {
        let text = fs::read_to_string(&asks.evidence).expect("the request");
        let binding = text.lines().next().expect("binding");
        format!("<<<IMPLEMENT-EPIC-ANSWER\n{binding}\n{items}\nIMPLEMENT-EPIC-ANSWER>>>\n")
    }

    pub fn repaired(cause: &str, commit: &str) -> String {
        format!(
            "## {cause}. fixed in {commit}\nchange: keep() keeps both\nfailed: run two logins: one was gone\ncase 1: test keeps_both: both are there\nnearby: code src/auth.rs:1: nothing else keeps\nrecovery: none: nothing is written\nelsewhere: the other callers: none\n"
        )
    }

    fn agreed(outcome: &Outcome, round: u8) {
        assert_eq!(
            (outcome.code, outcome.lines.last()),
            (0, Some(&format!("agreed round {round}"))),
            "{:?}",
            outcome.lines
        );
    }

    /// A child of two PRs whose review was begun, and the head of its second.
    pub fn second() -> (Child, [String; 2], String) {
        let mut child = Child::new();
        let pr = child.open(TEXT);
        child.served();
        let at = child.own.parent().expect("a folder").to_path_buf();
        let served = at.join("served.git").display().to_string();
        git(&at, &["clone", "-q", &served, "more"]);
        let more = at.join("more");
        git(&more, &["checkout", "-q", "-b", "more"]);
        write(&more, "src/more.rs", "fn more() {}\n");
        commit(&more, "One more");
        for to in ["more", "more:refs/pull/11/head"] {
            git(&more, &["push", "-q", "origin", to]);
        }
        let other = "a/app#11".to_owned();
        let there = git(&more, &["rev-parse", "HEAD"]);
        (child.looped.world.forge).add_change(&other, "more", &there);
        child.stands(&more, &other);
        child.others.push(more);
        let args = ReviewFirstArgs {
            prs: vec![pr.clone(), other.clone()],
            ..child.args()
        };
        let first = child.first_by(&args, &[]).expect("begun");
        assert!(has(&first, "STARTED first-1-1"), "{:?}", first.lines);
        (child, [pr, other], there)
    }

    /// The CI of `head` ended with `job` failed.
    fn red(child: &Child, round: u32, head: &str, job: &str) {
        red_of(child, "a/app#10", round, head, job);
    }

    fn red_of(child: &Child, pr: &str, round: u32, head: &str, job: &str) {
        let jobs = job.split(", ").map(|job| {
            serde_json::json!({
                "id": "1", "name": job, "url": "", "faults": [], "unread": [],
                "read": true, "stopped": false, "before": null,
                "steps": {"failed": [], "unrun": []},
            })
        });
        let record = serde_json::json!({
            "version": 1, "round": round, "subject": pr, "head": head,
            "url": "", "first_read": 0, "end": "all", "repeats": [], "running": [],
            "unchecked": [], "repair": null,
            "jobs": jobs.collect::<Vec<_>>(),
        });
        let file = child.step_dir().join(format!("red-{round}.json"));
        fs::write(file, record.to_string()).expect("red round");
    }

    impl Child {
        /// A child whose PR is open and pushed, and whose review was begun.
        pub fn begun() -> (Self, String) {
            let child = Self::new();
            let pr = child.open(TEXT);
            child.served();
            child.listed(&pr);
            let first = child.first();
            assert!(has(&first, "STARTED first-1-1"), "{:?}", first.lines);
            (child, pr)
        }

        pub fn answers(&self, id: &str, answer: &str) -> Verb {
            let file = self.own.with_file_name("answer.md");
            fs::write(&file, answer).expect("the answer");
            let args = ReviewFirstArgs {
                request: Some(id.to_owned()),
                answer: Some(file),
                ..self.args()
            };
            self.first_by(&args, &[])
        }

        pub fn says(&self, program: &str, body: &str) {
            self.machine.panel.script(program, &[Call::Says(body)]);
        }

        /// One finding, which the judge keeps, on the open PR `pr`.
        pub fn found(&self) {
            let head = self.head();
            self.says("codex", &format!("heads: {head}\n{FINDING}"));
            self.finds_nothing("sonnet", &head);
            self.says("claude", "B001 | KEEP | harm | src/auth.rs:1 loses it");
        }

        /// Go to the request for the owner's positions on the one finding.
        fn asked(&self) -> (Outcome, Request) {
            self.found();
            let job = self.job();
            assert_eq!(job.code, 0, "{:?}", job.lines);
            assert_eq!(self.machine.panel.reads().len(), 3);
            let asks = self.first();
            let first = request(&asks);
            (asks, first)
        }

        /// Both hold that the finding is to be repaired: the request for that.
        fn settled(&self, first: &Request) -> Request {
            let item = format!("## {ITEM}. repair blocking\n{REPAIR}");
            self.holds(first, &item, &item)
        }

        /// The owner gives `items` to `asks`, and then the negotiator `other`.
        fn holds(&self, asks: &Request, items: &str, other: &str) -> Request {
            let taken = self.answers(&asks.id, &ours(asks, items)).expect("taken");
            assert!(has(&taken, "accepted "), "{:?}", taken.lines);
            self.says("codex", other);
            let job = self.job();
            assert_eq!(job.code, 0, "{:?}", job.lines);
            request(&self.first())
        }

        /// The reviewer finds `item` done at `head`, in one call.
        fn checked(&self, head: &str, item: &str) {
            let asked = self.machine.panel.reads().len();
            self.says(
                "codex",
                &format!("heads: {head}\n## {item}. done: it is\nnew: 0"),
            );
            let job = self.job();
            assert_eq!(job.code, 0, "{:?}", job.lines);
            assert_eq!(self.machine.panel.reads().len(), asked + 1);
        }
    }

    /// Acceptance 1 and 2: a clean review agrees with one job, and wakes nobody.
    #[test]
    fn a_clean_review_wakes_no_owner() {
        let (child, _) = Child::begun();
        let head = child.head();
        for program in ["codex", "sonnet"] {
            child.finds_nothing(program, &head);
        }
        let job = child.job();
        assert_eq!(job.code, 0, "{:?}", job.lines);
        let after = child.first();
        agreed(&after, 1);
        assert!(!has(&after, "request "), "{:?}", after.lines);
        assert_eq!(child.machine.panel.reads().len(), 2);
        assert_eq!(child.jobs.borrow().len(), 1);
    }

    /// Acceptance 1, 3 and 4: a disputed finding is settled, repaired and checked by
    /// one command after another, whoever calls again, and no answer is paid twice.
    #[test]
    fn a_disputed_review_ends_in_agreement() {
        let (mut child, pr) = Child::begun();
        let (asks, first) = child.asked();
        // The owner and the negotiator are asked at the same time.
        assert!(has(&asks, "STARTED first-1-"), "{:?}", asks.lines);
        assert_eq!(request(&child.first()).id, first.id);
        // The first call of the next session has the answer already.
        child.next_session();
        let item = format!("## {ITEM}. repair blocking\n{REPAIR}");
        let refuted = format!(
            "## {ITEM}. no defect\nrefuted: contract AGENTS.md:1: the second login is dropped\njudgment: it is to be lost\n"
        );
        let second = child.holds(&first, &item, &refuted);
        assert!(second.id.starts_with("position-1-2-"), "{}", second.id);
        let text = fs::read_to_string(&second.evidence).expect("the request");
        assert!(text.contains("it is to be lost"), "{text}");
        child.next_session();
        let against =
            "against: code src/auth.rs:1: keep() has room for one\nanswers: contract AGENTS.md:1\n";
        let changed = "changed by: code src/auth.rs:1: keep() has room for one\n";
        let repair = child.holds(&second, &(item.clone() + against), &(item + changed));
        assert_eq!(child.machine.panel.reads().len(), 5);

        // The repair is asked for once, by the settled condition.
        let text = fs::read_to_string(&repair.evidence).expect("the request");
        assert!(text.contains("both logins are kept"), "{text}");
        child.next_session();
        let early = child.answers(&repair.id, &repaired(ITEM, &child.head()));
        assert!(early.is_err_and(|why| why.contains("no commit since the reviewed head")));
        let head = child.pushes(&pr, "fn login() { keep_both() }\n");
        let answer = repaired(ITEM, &head);
        let wrong = child.answers(&repair.id, &answer.replace("nearby: ", "near: "));
        assert!(wrong.is_err_and(|why| why.contains("no evidence for `nearby`")));
        let taken = child.answers(&repair.id, &answer).expect("taken");
        assert!(has(&taken, "STARTED first-1-"), "{:?}", taken.lines);
        assert!(child.answers(&repair.id, &answer).is_ok());
        let other = child.answers(&repair.id, &answer.replace("one was gone", "none"));
        assert!(other.is_err_and(|why| why.contains("otherwise")));

        child.checked(&head, ITEM);
        agreed(&child.first(), 2);
    }

    /// Acceptance 5: a red CI goes to the owner with the settled findings, one that
    /// comes while it repairs before its push, and one after the push only where the
    /// failed head is still there.
    #[test]
    fn a_red_ci_is_repaired_in_the_same_push() {
        let (child, pr) = Child::begun();
        let (_, first) = child.asked();
        let reviewed = child.head();
        red(&child, 1, &reviewed, "build");
        let repair = child.settled(&first);
        let text = fs::read_to_string(&repair.evidence).expect("the request");
        assert!(text.contains(ITEM) && text.contains("job build"), "{text}");

        red(&child, 2, &reviewed, "docs");
        let both = |head: &str| repaired(ITEM, head) + &repaired("job build", head);
        let stale = child.answers(&repair.id, &both(&reviewed));
        let open = request(&child.first());
        assert_ne!(open.id, repair.id);
        assert!(stale.is_err_and(|why| why.contains(&open.id) && why.contains("job docs")));

        // Pushed before it saw that one, its answers are to what it was asked.
        let head = child.pushes(&pr, "fn login() { keep_both() }\n");
        child.answers(&repair.id, &both(&head)).expect("taken");
        child.checked(&head, &format!("{ITEM}. done: it is\n## job build"));
        red(&child, 3, &head, "docs");
        let last = request(&child.first());
        let left = "## job docs. left: target: main has the same failure\n";
        let after = child.answers(&last.id, left).expect("taken");
        agreed(&after, 2);
    }

    /// A repair that its check refuses is asked for as before, also where CI is red
    /// again there, and the job may then be left.
    #[test]
    fn a_job_that_is_still_red_can_be_left() {
        let (child, pr) = Child::begun();
        for program in ["codex", "sonnet"] {
            child.finds_nothing(program, &child.head());
        }
        red(&child, 1, &child.head(), "build");
        assert_eq!(child.job().code, 0);
        let first = request(&child.first());
        let head = child.pushes(&pr, "fn login() { keep_both() }\n");
        child
            .answers(&first.id, &repaired("job build", &head))
            .expect("taken");
        child.says(
            "codex",
            &format!("heads: {head}\n## job build. not done: it fails as before\nnew: 0"),
        );
        assert_eq!(child.job().code, 0);
        red(&child, 2, &head, "build");
        let again = request(&child.first());
        let left = "## job build. left: target: main has the same failure\n";
        let taken = child.answers(&again.id, left).expect("taken");
        // The new failure is told by itself, once.
        let last = request(&taken);
        let text = fs::read_to_string(&last.evidence).expect("the request");
        assert!(text.contains(&format!("it failed at {head}")), "{text}");
        agreed(&child.answers(&last.id, left).expect("taken"), 2);
    }

    /// Acceptance 4: an agreement holds for the commits that were read. A push that
    /// nothing accounts for ends it, though what the review left is posted.
    #[test]
    fn a_push_after_the_agreement_is_no_agreement() {
        let (child, pr) = Child::begun();
        for program in ["codex", "sonnet"] {
            child.finds_nothing(program, &child.head());
        }
        assert_eq!(child.job().code, 0);
        agreed(&child.first(), 1);
        child.pushes(&pr, "fn login() { other() }\n");
        let after = child.first();
        assert!(
            after.code != 0 && has(&after, "blocked "),
            "{:?}",
            after.lines
        );
        assert!(!has(&after, "agreed "), "{:?}", after.lines);
    }

    /// Acceptance 4: what was left to CI has to be green or still to come, before the
    /// reviewer is asked to confirm it and after.
    #[test]
    fn a_check_left_to_ci_that_failed_is_no_agreement() {
        let (child, pr) = Child::begun();
        let head = child.head();
        for program in ["codex", "sonnet"] {
            child.finds_nothing(program, &head);
        }
        let revisions = child.fixed().revisions();
        TEST_DEMANDS.set(Some(Arc::new(move |_| {
            Ok(Demands {
                lists: vec![("demanded.json".to_owned(), Some("one".to_owned()))],
                words: Vec::new(),
                left: vec![LeftToCi {
                    of: pr.clone(),
                    check: "`make test`".to_owned(),
                    by: "tests".to_owned(),
                    why: "the machine is busy".to_owned(),
                }],
                repaired: Vec::new(),
                revisions: revisions.clone(),
            })
        })));
        let shows = |state: CheckState| {
            let check = Check {
                state,
                required: false,
                ..check("tests", Conclusion::Success)
            };
            let forge = &child.looped.world.forge;
            forge.script_checks("a/app", &head, vec![vec![check]]);
        };
        let blocked = || {
            let after = child.first();
            assert_eq!(after.code, 1, "{:?}", after.lines);
            assert!(
                after.lines.iter().any(|it| it.contains("isn't green at")),
                "{:?}",
                after.lines
            );
        };
        shows(CheckState::Done(Conclusion::Skipped));
        child.job();
        assert_eq!(child.machine.panel.reads().len(), 2);
        blocked();
        shows(CheckState::Running);
        assert!(has(&child.first(), "STARTED first-1-"));
        child.says(
            "codex",
            &format!("heads: {head}\n## lists. holds: AGENTS.md:1 asks for no other"),
        );
        assert_eq!(child.job().code, 0);
        agreed(&child.first(), 1);
        assert_eq!(child.machine.panel.reads().len(), 3);
        shows(CheckState::Done(Conclusion::Failure));
        blocked();
        TEST_DEMANDS.set(None);
    }

    /// Acceptance 5, with two PRs: each failure of one name is told and stays due where
    /// its head is, and a push to one PR excuses nothing on the other. The state names
    /// neither PR yet.
    #[test]
    fn a_failure_on_one_pr_is_not_repaired_on_another() {
        let (child, prs, there) = second();
        let [pr, other] = prs;
        let here = child.head();
        for program in ["codex", "sonnet"] {
            child.finds_nothing(program, &format!("{here},{there}"));
        }
        red(&child, 1, &here, "build");
        red_of(&child, &other, 2, &there, "build");
        let job = child.job();
        assert_eq!(job.code, 0, "{:?}", job.lines);
        let build = request(&child.first());
        let text = fs::read_to_string(&build.evidence).expect("the request");
        assert_eq!(text.matches("## job build").count(), 2, "{text}");
        for head in [&here, &there] {
            assert!(text.contains(&format!("it failed at {head}: ")), "{text}");
        }

        red_of(&child, &other, 3, &there, "build, docs");
        let head = child.pushes(&pr, "fn login() { keep_both() }\n");
        let fixed = repaired("job build", &head);
        let stale = child.answers(&build.id, &fixed);
        assert!(stale.is_err_and(|why| why.contains("job docs")));
        let both = request(&child.first());
        assert_ne!(both.id, build.id);
        let left = "## job docs. left: target: main has the same failure\n";
        let taken = child.answers(&both.id, &(fixed + left)).expect("taken");
        assert!(!has(&taken, "agreed "), "{:?}", taken.lines);
        child.says(
            "codex",
            &format!("heads: {head},{there}\n## job build. done: it is\nnew: 0"),
        );
        let job = child.job();
        assert_eq!(job.code, 0, "{:?}", job.lines);
        let still = request(&child.first());
        let text = fs::read_to_string(&still.evidence).expect("the request");
        assert!(
            text.contains("## job build") && text.contains(&there),
            "{text}"
        );
        assert!(!text.contains(&format!("it failed at {here}")), "{text}");
        assert!(!text.contains("job docs"), "{text}");
    }

    /// Acceptance 3: a call that was cut off at any stage is counted once by hand, and
    /// what was answered before it isn't asked again.
    #[test]
    fn a_cut_off_call_is_the_only_one_made_again() {
        let (child, pr) = Child::begun();
        let cut = |number: usize| {
            child.machine.killed.store(number, Ordering::SeqCst);
            let _ = catch_unwind(AssertUnwindSafe(|| child.job()));
            let open = child.first();
            assert_eq!(open.code, UNCERTAIN_EXIT, "{:?}", open.lines);
            let again = child.spent(&open);
            assert!(has(&again, "STARTED first-1-"), "{:?}", again.lines);
        };
        child.found();
        // The judge's, with both searches done.
        cut(3);
        assert_eq!(child.machine.panel.reads().len(), 2);
        assert_eq!(child.job().code, 0);
        let first = request(&child.first());
        let item = format!("## {ITEM}. repair blocking\n{REPAIR}");
        child.says("codex", &item);
        // The negotiator's, while the owner thinks.
        cut(1);
        assert_eq!(child.job().code, 0);
        child
            .answers(&first.id, &ours(&first, &item))
            .expect("taken");
        let repair = request(&child.first());
        let head = child.pushes(&pr, "fn login() { keep_both() }\n");
        child
            .answers(&repair.id, &repaired(ITEM, &head))
            .expect("taken");
        child.says(
            "codex",
            &format!("heads: {head}\n## {ITEM}. done: it is\nnew: 0"),
        );
        // The check's.
        cut(1);
        assert_eq!(child.job().code, 0);
        agreed(&child.first(), 2);
        assert_eq!(child.machine.panel.reads().len(), 5);
    }
}
