//! A child's review from its search to its agreement by one command (#9738), its
//! owner and its reviewers scripted.
#[cfg(test)]
mod child_review_tests {
    use super::super::{
        child_panel::child_panel_tests::{Child, TEXT, has},
        whole_run::panel::Call,
    };
    use crate::implement_epic_commands::{
        Outcome, ReviewFirstArgs, Verb, review_cli::sorting::UNCERTAIN_EXIT,
    };
    use std::{
        fs,
        panic::{AssertUnwindSafe, catch_unwind},
        path::PathBuf,
        sync::atomic::Ordering,
    };

    const FINDING: &str = "### 1. The login is dropped\nat: src/auth.rs:1\nSituation: a second login\nExpected: it is kept\nActual: keep() drops it\nRules: none\nAssumption: none\nRepair: keep both\nread: src/auth.rs\nfindings: 1";
    const REPAIR: &str = "failure: the second login is dropped\nrequired: both logins are kept\nproof: log in twice\nevidence: code src/auth.rs:1: keep() takes one\n";

    /// A request as the command printed it.
    struct Request {
        id: String,
        evidence: PathBuf,
    }

    fn request(outcome: &Outcome) -> Request {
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
    const ITEM: &str = "R1-B001";

    /// `items` as the owner's answer to `asks`.
    fn ours(asks: &Request, items: &str) -> String {
        let text = fs::read_to_string(&asks.evidence).expect("the request");
        let binding = text.lines().next().expect("binding");
        format!("<<<IMPLEMENT-EPIC-ANSWER\n{binding}\n{items}\nIMPLEMENT-EPIC-ANSWER>>>\n")
    }

    fn repaired(cause: &str, commit: &str) -> String {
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

    /// The CI of `head` ended with `job` failed.
    fn red(child: &Child, round: u32, head: &str, job: &str) {
        let record = serde_json::json!({
            "version": 1, "round": round, "subject": "a/app#10", "head": head,
            "url": "", "first_read": 0, "end": "all", "repeats": [], "running": [],
            "unchecked": [], "repair": null,
            "jobs": [{
                "id": "1", "name": job, "url": "", "faults": [], "unread": [],
                "read": true, "stopped": false, "before": null,
                "steps": {"failed": [], "unrun": []},
            }],
        });
        let file = child.step_dir().join(format!("red-{round}.json"));
        fs::write(file, record.to_string()).expect("red round");
    }

    impl Child {
        /// A child whose PR is open and pushed, and whose review was begun.
        fn begun() -> (Self, String) {
            let child = Self::new();
            let pr = child.open(TEXT);
            child.served();
            child.listed(&pr);
            let first = child.first();
            assert!(has(&first, "STARTED first-1-1"), "{:?}", first.lines);
            (child, pr)
        }

        fn answers(&self, id: &str, answer: &str) -> Verb {
            let file = self.own.with_file_name("answer.md");
            fs::write(&file, answer).expect("the answer");
            let args = ReviewFirstArgs {
                request: Some(id.to_owned()),
                answer: Some(file),
                ..self.args()
            };
            self.first_by(&args, &[])
        }

        fn says(&self, program: &str, body: &str) {
            self.machine.panel.script(program, &[Call::Says(body)]);
        }

        /// One finding, which the judge keeps, on the open PR `pr`.
        fn found(&self) {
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
            self.says("codex", &item);
            let taken = self.answers(&first.id, &ours(first, &item)).expect("taken");
            assert!(has(&taken, "accepted "), "{:?}", taken.lines);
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
        let repair = child.settled(&first);

        // The repair is asked for once, by the settled condition.
        let text = fs::read_to_string(&repair.evidence).expect("the request");
        assert!(text.contains("both logins are kept"), "{text}");
        child.next_session();
        assert_eq!(request(&child.first()).id, repair.id);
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
