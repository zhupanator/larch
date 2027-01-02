#[cfg(test)]
pub(in crate::red_main) mod enter_tests {
    use super::super::{
        ChangeNow, Checked, Entered, Entry, FailedJob, FailedJobs, KnownIssue, PushRun, Reach,
        RepairForge, Reported, Retry, enter, is_green,
    };
    use crate::{
        WorkflowRun,
        implement_epic::{
            ci::{Check, missing_check},
            forge::{Failure, FailureKind, RunFuture},
        },
        red_main::{
            FailureKey,
            checks::{BranchState, CHECKS, Failed, Passed, Verdict},
            claim::{
                self, Change, Claim, ClaimWrite, Me, Repair, Seen, Skill, StoredClaim, short_hash,
            },
            issue,
            land::{Own, give_up},
        },
    };
    use std::{
        collections::{BTreeMap, BTreeSet},
        fmt::Write as _,
        pin::pin,
        sync::Mutex,
        task::{Context, Poll, Waker},
    };

    pub(in crate::red_main) fn block_on<F: Future>(future: F) -> F::Output {
        let mut future = pin!(future);
        let mut context = Context::from_waker(Waker::noop());
        loop {
            if let Poll::Ready(value) = future.as_mut().poll(&mut context) {
                return value;
            }
        }
    }

    /// A failed job, whether GitHub itself failed, and the failed test.
    type Job = (&'static str, bool, &'static str);

    #[derive(Default)]
    pub(in crate::red_main) struct State {
        /// Newest first.
        runs: Vec<PushRun>,
        /// By run and attempt.
        failed: BTreeMap<(u64, u32), Vec<Job>>,
        claim: Option<StoredClaim>,
        writes: u32,
        /// Another session's record, written just before the next write.
        pub(in crate::red_main) rival: Option<Claim>,
        is_reader: bool,
        pub(in crate::red_main) checks: BranchState,
        unread: Option<String>,
        names: BTreeSet<String>,
        /// The runs with a job that shows no end.
        stuck: BTreeSet<u64>,
        /// Those with such a job beside a failure of the code's own.
        partial: BTreeSet<u64>,
        /// Whether the checks can't be read.
        no_checks: bool,
        /// Why the logs can't.
        log_error: Option<&'static str>,
        /// The jobs that the forge itself failed, and those run again.
        broken: Vec<String>,
        jobs_retried: Vec<String>,
        issues: Vec<(String, KnownIssue)>,
        comments: Vec<(u64, String)>,
        retries: Vec<Seen>,
        /// What GitHub answers to a retry, if it isn't a start.
        retry: Option<Retry>,
        /// The next calls about issues fail.
        issue_errors: u32,
        /// Another session files the same issue just before the next one.
        is_filed_twice: bool,
        logged: Vec<String>,
        pub(in crate::red_main) change: Option<ChangeNow>,
        log_reads: usize,
        reads: usize,
    }

    /// The first run of the second workflow, and the names of both.
    const BESIDE: u64 = 1000;
    const NAMES: [&str; 2] = ["Ship it", "Proofs"];

    /// GitHub with one repository. Commits are numbers, and each run contains the
    /// commits up to its own.
    #[derive(Default)]
    pub(in crate::red_main) struct Fake(Mutex<State>);

    pub(in crate::red_main) fn commit(number: u64) -> String {
        format!("{number:040}")
    }

    pub(in crate::red_main) fn done<'a, T: Send + 'a>(value: T) -> RunFuture<'a, T> {
        Box::pin(std::future::ready(Ok(value)))
    }

    impl Fake {
        pub(in crate::red_main) fn state<T>(&self, use_it: impl FnOnce(&mut State) -> T) -> T {
            use_it(&mut self.0.lock().expect("state"))
        }

        /// Add the newest run, or change the one that is there.
        fn run(&self, id: u64, attempt: u32, status: &str, conclusion: Option<&str>) {
            self.run_at(id, id, attempt, status, conclusion);
        }

        /// The same for the run of commit `at`. The runs from [`BESIDE`] on are
        /// those of the second workflow.
        fn run_at(&self, id: u64, at: u64, attempt: u32, status: &str, conclusion: Option<&str>) {
            let name = NAMES[usize::from(id >= BESIDE)];
            let run = PushRun {
                run: WorkflowRun {
                    database_id: id,
                    status: status.to_owned(),
                    conclusion: conclusion.map(str::to_owned),
                    head_sha: commit(at),
                    event: "push".to_owned(),
                    workflow_name: name.to_owned(),
                    attempt,
                },
                is_recent: true,
            };
            self.state(|state| {
                state.runs.retain(|own| own.run.database_id != id);
                state.runs.insert(0, run);
            });
        }

        pub(in crate::red_main) fn green(&self, id: u64) {
            self.run(id, 1, "completed", Some("success"));
        }

        pub(in crate::red_main) fn red(&self, id: u64, test: &'static str) {
            self.run(id, 1, "completed", Some("failure"));
            self.fail(id, 1, &[("tests", false, test)]);
        }

        fn fail(&self, id: u64, attempt: u32, jobs: &[Job]) {
            self.state(|state| state.failed.insert((id, attempt), jobs.to_vec()));
        }

        pub(in crate::red_main) fn claim(&self) -> Option<Claim> {
            self.state(|state| state.claim.as_ref().and_then(|own| Claim::parse(&own.text)))
        }

        pub(in crate::red_main) fn change_claim(&self, change: impl FnOnce(&mut Claim)) {
            let mut claim = self.claim().expect("a claim");
            change(&mut claim);
            self.state(|state| store(state, &claim));
        }

        pub(in crate::red_main) fn issues(&self) -> Vec<(String, KnownIssue)> {
            self.state(|state| state.issues.clone())
        }

        pub(in crate::red_main) fn enter(&self, me: &Me<'_>) -> Entered {
            self.enter_with(me, &mut Reported::new())
        }

        fn enter_with(&self, me: &Me<'_>, reported: &mut Reported) -> Entered {
            let gone = short_hash("gone");
            block_on(enter(self, me, &|token| token == gone, reported)).expect("an answer")
        }
    }

    fn store(state: &mut State, claim: &Claim) {
        state.writes += 1;
        state.claim = Some(StoredClaim {
            commit: format!("record {}", state.writes),
            text: claim.render().expect("a record"),
        });
    }

    impl RepairForge for Fake {
        fn repository(&self) -> &'static str {
            "o/r"
        }

        fn runs(&self) -> RunFuture<'_, Vec<PushRun>> {
            done(self.state(|state| {
                state.reads += 1;
                state.runs.clone()
            }))
        }

        fn checks(&self, _: Reach) -> RunFuture<'_, Checked> {
            let failed = || Err(Failure::new(FailureKind::Denied, "no"));
            let state = self.state(|own| {
                if own.no_checks {
                    failed()
                } else {
                    Ok(Checked {
                        state: own.checks.clone(),
                        unread: own.unread.clone(),
                        names: own.names.clone(),
                        broken: own.broken.clone(),
                    })
                }
            });
            Box::pin(std::future::ready(state))
        }

        fn check_log<'a>(&'a self, check: &'a Check) -> RunFuture<'a, Option<String>> {
            if let Some(why) = self.state(|state| state.log_error) {
                let why = Failure::new(FailureKind::Other, why);
                return Box::pin(std::future::ready(Err(why)));
            }
            done((check.name == "job").then(|| "make: *** [unit] Error 2".to_owned()))
        }

        fn failed_jobs(&self, seen: Seen) -> RunFuture<'_, FailedJobs> {
            if self.state(|state| state.stuck.contains(&seen.run)) {
                let failure = Failure::new(FailureKind::Contradicted, "`job` shows no end");
                return Box::pin(std::future::ready(Err(failure)));
            }
            let jobs = self.state(|state| state.failed.get(&(seen.run, seen.attempt)).cloned());
            let jobs = jobs.unwrap_or_default().into_iter();
            let jobs = jobs.map(|(name, is_infra, _)| FailedJob {
                name: name.to_owned(),
                is_infra,
            });
            done(FailedJobs {
                jobs: jobs.collect(),
                is_partial: self.state(|state| state.partial.contains(&seen.run)),
            })
        }

        fn retry_job<'a>(&'a self, job: &'a str) -> RunFuture<'a, Retry> {
            done(self.state(|state| {
                state.jobs_retried.push(job.to_owned());
                state.retry.unwrap_or(Retry::Started)
            }))
        }

        fn log<'a>(&'a self, seen: Seen, jobs: &'a [String]) -> RunFuture<'a, Option<String>> {
            if let Some(why) = self.state(|state| state.log_error) {
                let why = Failure::new(FailureKind::Other, why);
                return Box::pin(std::future::ready(Err(why)));
            }
            done(self.state(|state| {
                state.log_reads += 1;
                state.logged.extend_from_slice(jobs);
                let failed = state.failed.get(&(seen.run, seen.attempt))?;
                let mut log = String::new();
                for (job, _, test) in failed {
                    if jobs.iter().any(|name| name == job) {
                        let _ = writeln!(log, "{job}\trun\t     Summary [ 1s] 1 test run");
                        let _ = writeln!(log, "{job}\trun\t        FAIL [   0.1s] {test}");
                    }
                }
                Some(log)
            }))
        }

        fn retry(&self, seen: Seen) -> RunFuture<'_, Retry> {
            let answer = self.state(|state| {
                state.retries.push(seen);
                state.retry.take()
            });
            if answer != Some(Retry::Refused) {
                self.run(seen.run, seen.attempt + 1, "in_progress", None);
            }
            done(answer.unwrap_or(Retry::Started))
        }

        fn change(&self, _: u64) -> RunFuture<'_, ChangeNow> {
            done(self.state(|state| state.change.clone().expect("a change")))
        }

        fn contains<'a>(&'a self, commit: &'a str, contained: &'a str) -> RunFuture<'a, bool> {
            done(contained <= commit)
        }

        fn read_claim(&self) -> RunFuture<'_, Option<StoredClaim>> {
            done(self.state(|state| {
                state.reads += 1;
                state.claim.clone()
            }))
        }

        fn write_claim<'a>(
            &'a self,
            before: Option<&'a str>,
            after: Option<&'a str>,
            _: &'a str,
        ) -> RunFuture<'a, ClaimWrite> {
            done(self.state(|state| {
                if state.is_reader {
                    return ClaimWrite::Refused("read only".to_owned());
                }
                if let Some(rival) = state.rival.take() {
                    store(state, &rival);
                }
                if state.claim.as_ref().map(|own| own.commit.as_str()) != before {
                    return ClaimWrite::Lost;
                }
                match after.map(|text| Claim::parse(text).expect("a sound record")) {
                    Some(claim) => store(state, &claim),
                    None => state.claim = None,
                }
                ClaimWrite::Written
            }))
        }

        fn issues(&self) -> RunFuture<'_, Vec<KnownIssue>> {
            Box::pin(std::future::ready(self.state(|state| {
                if state.issue_errors > 0 {
                    state.issue_errors -= 1;
                    return Err(Failure::new(FailureKind::Timeout, "no answer"));
                }
                Ok(state.issues.iter().map(|(_, own)| own.clone()).collect())
            })))
        }

        fn newest_issues(&self) -> RunFuture<'_, Vec<KnownIssue>> {
            RepairForge::issues(self)
        }

        fn issue(&self, number: u64) -> RunFuture<'_, Option<KnownIssue>> {
            let issues = block_on(RepairForge::issues(self));
            let own = |all: Vec<KnownIssue>| all.into_iter().find(|own| own.number == number);
            Box::pin(std::future::ready(issues.map(own)))
        }

        fn create_issue<'a>(&'a self, title: &'a str, body: &'a str) -> RunFuture<'a, u64> {
            done(self.state(|state| {
                let mut number = 0;
                for _ in 0..=u32::from(std::mem::take(&mut state.is_filed_twice)) {
                    number = 100 + state.issues.len() as u64;
                    let issue = KnownIssue {
                        number,
                        open: true,
                        body: body.to_owned(),
                    };
                    state.issues.push((title.to_owned(), issue));
                }
                number
            }))
        }

        fn add_to_issue<'a>(
            &'a self,
            number: u64,
            title: Option<&'a str>,
            more: &'a str,
        ) -> RunFuture<'a, ()> {
            self.state(|state| {
                let mut issues = state.issues.iter_mut();
                let own = issues.find(|(_, own)| own.number == number).expect("issue");
                own.1.body.push_str(more);
                if let Some(title) = title {
                    title.clone_into(&mut own.0);
                }
            });
            done(())
        }

        fn close_issue<'a>(&'a self, number: u64, _: bool, comment: &'a str) -> RunFuture<'a, ()> {
            self.state(|state| {
                state.comments.push((number, comment.to_owned()));
                let mut issues = state.issues.iter_mut();
                let own = issues.find(|(_, own)| own.number == number).expect("issue");
                own.1.open = false;
            });
            done(())
        }
    }

    pub(in crate::red_main) struct Session {
        pub(in crate::red_main) token: String,
        incident: String,
    }

    pub(in crate::red_main) fn session(name: &str) -> Session {
        Session {
            token: short_hash(name),
            incident: short_hash(&format!("incident of {name}")),
        }
    }

    impl Session {
        pub(in crate::red_main) fn at(&self, now: i64) -> Me<'_> {
            Me {
                token: &self.token,
                skill: Skill::Implement,
                may_merge: true,
                owner_gone: false,
                waits: false,
                incident: &self.incident,
                now,
            }
        }
    }

    #[test]
    fn a_green_main_costs_one_read_of_each_and_changes_nothing() {
        let fake = Fake::default();
        assert_eq!(fake.enter(&session("a").at(0)).entry, Entry::NoRuns);
        fake.green(1);
        fake.run(2, 1, "in_progress", None);
        let entered = fake.enter(&session("a").at(0));
        assert_eq!((entered.entry, entered.run), (Entry::Green, Some(1)));
        assert_eq!(fake.state(|state| (state.writes, state.reads)), (0, 4));
        assert_eq!(fake.issues(), []);
    }

    #[test]
    fn one_session_repairs_and_the_others_go_on() {
        let (fake, a, b) = (Fake::default(), session("a"), session("b"));
        fake.green(1);
        fake.red(2, "x::bin one");
        let first = fake.enter(&a.at(0));
        assert_eq!(first.entry, Entry::Mine);
        assert_eq!(fake.enter(&b.at(1)).entry, Entry::Claimed);
        // Asked again, it goes on with the same issue and the same branch.
        let again = fake.enter(&a.at(2));
        assert_eq!((again.entry, again.branch()), (Entry::Mine, first.branch()));
        let issues = fake.issues();
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0].0, "Emergency main fix: tests: x::bin one");
        assert_eq!(fake.claim().expect("claim").incidents[0].issue, Some(100));
        // After an hour of silence another one takes it over, on another branch.
        let taken = fake.enter(&b.at(3 + 60 * 60));
        assert_eq!(taken.entry, Entry::Mine);
        assert_ne!(taken.branch(), first.branch());
        assert_eq!(fake.enter(&a.at(4 + 60 * 60)).entry, Entry::Claimed);
        assert_eq!(fake.issues().len(), 1);
    }

    #[test]
    fn a_session_that_has_ended_loses_its_claim_at_once() {
        let (fake, gone, a) = (Fake::default(), session("gone"), session("a"));
        fake.red(2, "x::bin one");
        assert_eq!(fake.enter(&gone.at(0)).entry, Entry::Mine);
        assert_eq!(fake.enter(&a.at(1)).entry, Entry::Mine);
        // The living one doesn't, though the call began while the other had it.
        let living = fake.claim();
        let other = Fake::default();
        other.red(2, "x::bin one");
        other.enter(&gone.at(0));
        other.state(|state| state.rival = living);
        assert_eq!(other.enter(&session("b").at(1)).entry, Entry::Claimed);
    }

    #[test]
    fn whoever_loses_the_race_reads_again_and_files_nothing() {
        let (other, a, b) = (Fake::default(), session("a"), session("b"));
        other.red(2, "x::bin one");
        other.enter(&b.at(0));
        let fake = Fake::default();
        fake.red(2, "x::bin one");
        fake.state(|state| state.rival = other.claim());
        assert_eq!(fake.enter(&a.at(1)).entry, Entry::Claimed);
        assert_eq!(fake.issues(), []);
    }

    #[test]
    fn whoever_loses_the_race_closes_nothing() {
        let (fake, a) = (Fake::default(), session("a"));
        fake.red(2, "x::bin one");
        fake.enter(&a.at(0));
        fake.change_claim(|claim| {
            claim.incidents[0].in_repair = true;
            claim.repair = Repair::Verifying {
                merge_commit: commit(3),
            };
        });
        fake.green(4);
        // The failure is seen again before this session writes.
        let mut rival = fake.claim().expect("claim");
        let seen = Seen { run: 5, attempt: 1 };
        rival.incidents[0].seen = seen;
        rival.incidents[0].workflows = BTreeMap::from([("CI".to_owned(), seen)]);
        fake.state(|state| state.rival = Some(rival));
        assert_eq!(fake.enter(&a.at(1)).entry, Entry::Verifying);
        assert!(fake.issues()[0].1.open);
    }

    #[test]
    fn an_issue_filed_before_a_crash_is_found_again() {
        let (fake, a) = (Fake::default(), session("a"));
        fake.red(2, "x::bin one");
        fake.enter(&a.at(0));
        fake.change_claim(|claim| claim.incidents[0].issue = None);
        fake.enter(&a.at(1));
        assert_eq!(fake.issues().len(), 1);
        assert_eq!(fake.claim().expect("claim").incidents[0].issue, Some(100));
    }

    #[test]
    fn a_failure_that_somebody_else_saw_gets_its_own_issue_from_the_owner() {
        let (fake, a, b) = (Fake::default(), session("a"), session("b"));
        fake.red(2, "x::bin one");
        fake.enter(&a.at(0));
        fake.red(3, "x::bin two");
        assert_eq!(fake.enter(&b.at(1)).entry, Entry::Claimed);
        assert_eq!(fake.issues().len(), 1);
        assert_eq!(fake.enter(&a.at(2)).entry, Entry::Mine);
        assert_eq!(fake.issues().len(), 2);
    }

    #[test]
    fn a_workflow_with_a_job_that_shows_no_end_hides_no_other_failure() {
        let a = session("a");
        for stuck in [2, BESIDE + 1] {
            let fake = Fake::default();
            for id in [2, BESIDE + 1] {
                fake.run_at(id, 2, 1, "completed", Some("failure"));
                fake.fail(id, 1, &[("tests", false, "x::bin one")]);
            }
            fake.state(|state| state.stuck.insert(stuck));
            assert_eq!(block_on(is_green(&fake)), Ok(false));
            let entered = fake.enter(&a.at(0));
            let red = if stuck == 2 { BESIDE + 1 } else { 2 };
            assert_eq!((entered.entry, entered.run), (Entry::Mine, Some(red)));
            assert_eq!(entered.unread.as_deref(), Some("`job` shows no end"));
            // Alone, or beside a green one, it is neither green nor red.
            fake.run_at(red, 2, 1, "completed", Some("success"));
            let answer = block_on(enter(&fake, &a.at(0), &|_| false, &mut Reported::new()));
            assert_eq!(
                answer.map_err(|own| own.kind).err(),
                Some(FailureKind::Contradicted)
            );
        }
    }

    #[test]
    fn a_failure_of_another_workflow_is_proven_by_that_workflow() {
        let (fake, a) = (Fake::default(), session("a"));
        fake.green(2);
        let beside = |id, at, conclusion| {
            fake.run_at(id, at, 1, "completed", Some(conclusion));
        };
        beside(BESIDE + 1, 2, "failure");
        fake.fail(BESIDE + 1, 1, &[("tests", false, "x::bin one")]);
        let entered = fake.enter(&a.at(0));
        assert_eq!(
            (entered.entry, entered.run),
            (Entry::Mine, Some(BESIDE + 1))
        );
        fake.change_claim(|claim| {
            claim.incidents[0].in_repair = true;
            claim.repair = Repair::Verifying {
                merge_commit: commit(3),
            };
        });
        // The other one alone proves nothing about it.
        fake.green(3);
        fake.run_at(BESIDE + 2, 3, 1, "in_progress", None);
        assert_eq!(fake.enter(&a.at(1)).entry, Entry::Verifying);
        assert!(fake.issues()[0].1.open);
        beside(BESIDE + 2, 3, "success");
        assert_eq!(fake.enter(&a.at(2)).entry, Entry::Green);
        assert_eq!(fake.claim(), None);
        assert!(!fake.issues()[0].1.open);
    }

    /// One merge repairs two workflows: each issue names the green run of its own one.
    #[test]
    fn each_repaired_workflow_is_proven_by_its_own_run_in_its_issue() {
        let (fake, a) = (Fake::default(), session("a"));
        fake.red(2, "x::bin one");
        fake.run_at(BESIDE + 1, 2, 1, "completed", Some("failure"));
        fake.fail(BESIDE + 1, 1, &[("tests", false, "x::bin two")]);
        assert_eq!(fake.enter(&a.at(0)).entry, Entry::Mine);
        fake.change_claim(|claim| {
            for incident in &mut claim.incidents {
                incident.in_repair = true;
            }
            claim.repair = Repair::Verifying {
                merge_commit: commit(3),
            };
        });
        fake.green(3);
        fake.run_at(BESIDE + 2, 3, 1, "completed", Some("success"));
        assert_eq!(fake.enter(&a.at(1)).entry, Entry::Green);
        let (issues, comments) = (fake.issues(), fake.state(|state| state.comments.clone()));
        assert_eq!(comments.len(), 2, "{comments:?}");
        for (number, comment) in comments {
            let of = |(_, own): &&(String, KnownIssue)| own.number == number;
            let body = &issues.iter().find(of).expect("its issue").1.body;
            let green = if body.contains("x::bin two") {
                BESIDE + 2
            } else {
                3
            };
            assert!(
                comment.ends_with(&format!("/actions/runs/{green}")),
                "{comment}"
            );
        }
    }

    #[test]
    fn another_workflow_without_a_result_holds_up_nobody() {
        let (fake, a) = (Fake::default(), session("a"));
        fake.red(2, "x::bin one");
        fake.enter(&a.at(0));
        fake.change_claim(|claim| {
            claim.incidents[0].in_repair = true;
            claim.repair = Repair::Verifying {
                merge_commit: commit(3),
            };
        });
        fake.run_at(BESIDE + 1, 2, 1, "completed", Some("success"));
        fake.run_at(BESIDE + 2, 3, 1, "in_progress", None);
        fake.green(3);
        assert_eq!(fake.enter(&a.at(1)).entry, Entry::Green);
        assert_eq!(fake.claim(), None);
    }

    #[test]
    fn the_same_test_red_in_two_workflows_is_one_emergency() {
        let (fake, a) = (Fake::default(), session("a"));
        fake.run_at(BESIDE + 1, 2, 1, "completed", Some("failure"));
        let failed = [
            ("tests", false, "x::bin one"),
            ("more", false, "x::bin two"),
        ];
        fake.fail(BESIDE + 1, 1, &failed);
        fake.red(2, "x::bin one");
        assert_eq!(fake.enter(&a.at(0)).entry, Entry::Mine);
        let claim = fake.claim().expect("a claim");
        let shared = &claim.incidents[0];
        assert_eq!((claim.incidents.len(), shared.workflows.len()), (2, 2));
        assert_ne!(shared.id, claim.incidents[1].id);
        assert_eq!(fake.issues().len(), 2);
        // Both have to prove the repair.
        fake.change_claim(|claim| {
            for incident in &mut claim.incidents {
                incident.in_repair = true;
            }
            claim.repair = Repair::Verifying {
                merge_commit: commit(3),
            };
        });
        fake.run_at(BESIDE + 2, 3, 1, "completed", Some("success"));
        assert_eq!(fake.enter(&a.at(1)).entry, Entry::Verifying);
        // The first run of the other one that is green doesn't have it.
        fake.run_at(50, 2, 1, "completed", Some("success"));
        assert_eq!(fake.enter(&a.at(2)).entry, Entry::Verifying);
        fake.green(60);
        assert_eq!(fake.enter(&a.at(3)).entry, Entry::Green);
        assert!(fake.issues().iter().all(|(_, own)| !own.open));
    }

    #[test]
    fn a_repair_is_followed_from_its_merge_to_the_closed_issue() {
        let (fake, a) = (Fake::default(), session("a"));
        fake.red(2, "x::bin one");
        let branch = fake.enter(&a.at(0)).branch();
        fake.change_claim(|claim| {
            claim.incidents[0].in_repair = true;
            claim.repair = Repair::Submitted {
                change: Change {
                    number: 7,
                    head: commit(3),
                },
            };
        });
        fake.state(|state| state.change = Some(ChangeNow::Open { head: commit(3) }));
        let entered = fake.enter(&a.at(1));
        assert_eq!(entered.entry, Entry::Mine);
        assert_eq!(entered.change().map(|change| change.number), Some(7));
        fake.state(|state| {
            state.change = Some(ChangeNow::Merged {
                head: commit(3),
                commit: commit(4),
            });
        });
        assert_eq!(fake.enter(&a.at(2)).entry, Entry::Verifying);
        // A green run without the repair proves nothing.
        fake.green(3);
        assert_eq!(fake.enter(&a.at(3)).entry, Entry::Verifying);
        fake.green(5);
        let mut reported = Reported::new();
        assert_eq!(fake.enter_with(&a.at(4), &mut reported).entry, Entry::Green);
        assert_eq!(fake.claim(), None);
        let issues = fake.issues();
        assert_eq!(
            issues.len(),
            1,
            "the repaired failure is not reported again"
        );
        assert!(!issues[0].1.open);
        let comments = fake.state(|state| state.comments.clone());
        assert!(comments[0].1.contains(&commit(4)), "{comments:?}");
        assert!(branch.is_some());
    }

    #[test]
    fn a_repair_that_changed_or_was_closed_is_made_again_on_a_new_branch() {
        let other = ChangeNow::Merged {
            head: commit(9),
            commit: commit(10),
        };
        for now in [
            ChangeNow::Closed,
            ChangeNow::Open { head: commit(9) },
            other,
        ] {
            let (fake, a) = (Fake::default(), session("a"));
            fake.red(2, "x::bin one");
            let branch = fake.enter(&a.at(0)).branch();
            fake.change_claim(|claim| {
                claim.repair = Repair::Waiting {
                    change: Change {
                        number: 7,
                        head: commit(3),
                    },
                    taken: false,
                };
            });
            fake.state(|state| state.change = Some(now));
            let entered = fake.enter(&a.at(1));
            assert_eq!((entered.entry, entered.change()), (Entry::Mine, None));
            assert_ne!(entered.branch(), branch);
        }
    }

    #[test]
    fn a_failure_of_github_itself_is_tried_again_once() {
        let (fake, a) = (Fake::default(), session("a"));
        fake.run(2, 1, "completed", Some("failure"));
        fake.fail(2, 1, &[("tests", true, "")]);
        assert_eq!(fake.enter(&a.at(0)).entry, Entry::Retrying);
        assert_eq!(fake.enter(&a.at(1)).entry, Entry::Retrying);
        assert_eq!(fake.state(|state| state.retries.len()), 1);
        assert_eq!(fake.claim(), None);
        // Green: nothing to repair and nothing to report.
        fake.run(2, 2, "completed", Some("success"));
        assert_eq!(fake.enter(&a.at(2)).entry, Entry::Green);
        assert_eq!(fake.issues(), []);
        // Red again: now somebody has to look.
        fake.run(2, 2, "completed", Some("failure"));
        fake.fail(2, 2, &[("tests", true, "")]);
        assert_eq!(fake.enter(&a.at(3)).entry, Entry::Mine);
        assert_eq!(fake.state(|state| state.retries.len()), 1);
        assert_eq!(fake.issues().len(), 1);
    }

    #[test]
    fn a_run_cancelled_before_it_was_tried_again_hides_no_failure() {
        let (fake, a) = (Fake::default(), session("a"));
        fake.red(2, "x::bin one");
        fake.run(3, 2, "in_progress", None);
        let entered = fake.enter(&a.at(0));
        assert_eq!((entered.entry, entered.run), (Entry::Mine, Some(2)));
    }

    /// The checks of commit `at`, which ended at `ended`.
    fn checks(at: u64, ended: u64, failed: &[&str]) -> BranchState {
        BranchState::Known(Verdict {
            commit: commit(at),
            ended,
            failed: (failed.iter())
                .map(|name| Failed {
                    commit: commit(at),
                    check: missing_check((*name).to_owned()),
                })
                .collect(),
            passed: if failed.is_empty() {
                vec![passed("buildkite/build", at, ended)]
            } else {
                Vec::new()
            },
        })
    }

    fn passed(name: &str, at: u64, ended: u64) -> Passed {
        Passed {
            name: format!("check required/{name}"),
            commit: commit(at),
            ended,
        }
    }

    #[test]
    fn without_a_workflow_the_checks_of_the_commits_decide() {
        let (a, b) = (session("a"), session("b"));
        let fake = Fake::default();
        let now = |checks: BranchState| fake.state(|state| state.checks = checks);
        assert_eq!(fake.enter(&a.at(0)).entry, Entry::NoRuns);
        now(BranchState::Open(Vec::new()));
        assert_eq!(fake.enter(&a.at(0)).entry, Entry::Unknown);
        fake.state(|state| state.no_checks = true);
        let unread = fake.enter(&a.at(0));
        assert_eq!(
            (unread.entry, unread.unread),
            (Entry::Unknown, Some("no".to_owned()))
        );
        fake.state(|state| state.no_checks = false);
        now(checks(3, 100, &["buildkite/build"]));
        let entered = fake.enter(&a.at(0));
        assert_eq!(entered.entry, Entry::Mine);
        assert_eq!((entered.run, entered.commit), (None, Some(commit(3))));
        assert_eq!(fake.enter(&b.at(0)).entry, Entry::Claimed);
        assert_eq!(fake.issues().len(), 1);
        assert!(fake.issues()[0].0.contains("buildkite/build"));
        // Its merge is proven by a green commit that has it, and by no other.
        fake.change_claim(|claim| {
            for incident in &mut claim.incidents {
                incident.in_repair = true;
                // The same failure in a job of a workflow, whose runs prove that one.
                incident.failures.push(claim::Failure::from(&FailureKey {
                    job: "unit".to_owned(),
                    test: "x::bin one".to_owned(),
                    is_unique: true,
                }));
            }
            claim.repair = Repair::Verifying {
                merge_commit: commit(5),
            };
        });
        fake.state(|own| own.names = BTreeSet::from(["check required/buildkite/build".to_owned()]));
        // The check that failed proves it, and no other one does.
        let lint = |at| passed("lint", at, 300);
        for (state, entry) in [
            (BranchState::Open(vec![lint(5)]), Entry::Unknown),
            (checks(4, 150, &[]), Entry::Verifying),
            (
                BranchState::Open(vec![passed("buildkite/build", 5, 200), lint(4)]),
                Entry::Green,
            ),
        ] {
            now(state);
            assert_eq!(fake.enter(&a.at(60)).entry, entry);
        }
        let issues = fake.issues();
        assert!(issues.len() == 1 && !issues[0].1.open, "{issues:?}");
    }

    /// The claim of session `a` on the red checks `docs` and `build`, whose repair
    /// is the commit 5.
    fn repaired(fake: &Fake) {
        fake.state(|state| state.checks = checks(3, 100, &["docs", "build"]));
        assert_eq!(fake.enter(&session("a").at(0)).entry, Entry::Mine);
        fake.change_claim(|claim| {
            for incident in &mut claim.incidents {
                incident.in_repair = true;
            }
            claim.repair = Repair::Verifying {
                merge_commit: commit(5),
            };
        });
    }

    /// Checks may have been run in another order than that of the commits.
    #[test]
    fn a_repair_is_proven_only_by_checks_that_all_have_it() {
        let (fake, a) = (Fake::default(), session("a"));
        repaired(&fake);
        for (docs, entry) in [(4, Entry::Verifying), (6, Entry::Green)] {
            let good = vec![passed("docs", docs, 300), passed("build", 5, 200)];
            fake.state(|state| state.checks = BranchState::Open(good));
            assert_eq!(fake.enter(&a.at(60)).entry, entry, "{docs}");
        }
    }

    /// Nothing proves the repair of a check that the branch has no more, so its
    /// claim ends without a proof once nobody holds it. Another one's is proven.
    #[test]
    fn the_claim_on_a_check_that_is_gone_ends_when_it_is_free() {
        let (fake, a, b) = (Fake::default(), session("a"), session("b"));
        let of = |names: &[&str]| {
            let names = names.iter().map(|name| format!("check required/{name}"));
            names.collect::<BTreeSet<_>>()
        };
        let red = |at: u64, name: &str| {
            fake.state(|state| state.checks = checks(at, 100 + at, &[name]));
            let incident = claim::short_hash(name);
            let me = Me {
                incident: &incident,
                ..a.at(0)
            };
            assert_eq!(fake.enter(&me).entry, Entry::Mine);
        };
        red(3, "docs");
        red(4, "build");
        fake.change_claim(|claim| {
            assert_eq!(claim.incidents.len(), 2);
            for incident in &mut claim.incidents {
                incident.in_repair = true;
            }
            claim.repair = Repair::Verifying {
                merge_commit: commit(5),
            };
        });
        let good = |name: &str| BranchState::Open(vec![passed(name, 6, 300)]);
        for (state, names, unread, entry) in [
            // The other one has no result yet.
            (good("lint"), of(&["lint", "build"]), None, Entry::Unknown),
            // Whether it is gone isn't known.
            (good("build"), of(&["build"]), Some("no"), Entry::Unknown),
            (good("build"), of(&["build", "docs"]), None, Entry::Unknown),
            (good("build"), of(&["build"]), None, Entry::Verifying),
        ] {
            fake.state(|own| {
                (own.checks, own.names) = (state, names);
                own.unread = unread.map(str::to_owned);
            });
            assert_eq!(fake.enter(&a.at(60)).entry, entry);
        }
        let free = fake.enter(&b.at(3700));
        assert_eq!((free.entry, free.run), (Entry::Green, None));
        assert_eq!(free.claim, None);
        for (title, issue) in fake.issues() {
            assert_eq!(issue.open, title.contains("docs"), "{title}");
        }
    }

    /// Two failures of checks that `a` claims: `docs` at commit 3, whose repair is
    /// commit 4, and `build` at commit 5, whose repair is commit 6.
    fn two_repairs(fake: &Fake, a: &Session) {
        for (at, name) in [(3, "docs"), (5, "build")] {
            fake.state(|state| state.checks = checks(at, at * 100, &[name]));
            let incident = claim::short_hash(name);
            let me = Me {
                incident: &incident,
                ..a.at(0)
            };
            assert_eq!(fake.enter(&me).entry, Entry::Mine);
        }
        fake.change_claim(|claim| {
            claim.incidents[0].merge_commits = vec![commit(4)];
            claim.incidents[1].in_repair = true;
            claim.repair = Repair::Verifying {
                merge_commit: commit(6),
            };
        });
    }

    /// `docs` ran last before `build` failed, and a filter by path keeps it from
    /// the later commits.
    #[test]
    fn each_check_is_proven_by_its_own_result() {
        let (fake, a) = (Fake::default(), session("a"));
        two_repairs(&fake, &a);
        // Its own result has to hold the repair.
        let early = vec![passed("build", 5, 650), passed("docs", 4, 450)];
        fake.state(|state| state.checks = BranchState::Open(early));
        assert_eq!(fake.enter(&a.at(60)).entry, Entry::Verifying);
        let good = vec![passed("build", 6, 700), passed("docs", 4, 450)];
        fake.state(|state| state.checks = BranchState::Open(good));
        let end = fake.enter(&a.at(120));
        assert_eq!((end.entry, end.claim), (Entry::Green, None));
        assert!(fake.issues().iter().all(|(_, issue)| !issue.open));
    }

    /// Nobody can prove the repair of a check that is gone, also where the branch
    /// has no good check and none at all.
    #[test]
    fn the_claim_on_the_last_check_ends_when_it_is_free() {
        let names = BTreeSet::from(["check required/lint".to_owned()]);
        for (state, names) in [
            (BranchState::Nothing, BTreeSet::new()),
            (BranchState::Open(Vec::new()), names),
        ] {
            let (fake, a, b) = (Fake::default(), session("a"), session("b"));
            two_repairs(&fake, &a);
            fake.state(|own| (own.checks, own.names) = (state.clone(), names));
            fake.state(|own| own.unread = Some("no".to_owned()));
            assert_eq!(fake.enter(&b.at(3700)).entry, Entry::Unknown);
            fake.state(|own| own.unread = None);
            assert_eq!(fake.enter(&a.at(60)).entry, Entry::Verifying);
            let free = fake.enter(&b.at(3700));
            assert_eq!((free.entry, free.commit), (Entry::Green, None));
            assert_eq!(free.claim, None);
            assert!(fake.issues().iter().all(|(_, issue)| issue.open));
        }
    }

    #[test]
    fn a_failure_whose_log_cannot_be_read_goes_by_the_name_of_its_job() {
        let fake = Fake::default();
        fake.red(2, "a::b");
        fake.state(|state| state.log_error = Some("HTTP 503"));
        let mine = fake.enter(&session("a").at(0));
        assert_eq!(mine.entry, Entry::Mine);
        assert!(mine.unread.expect("told").contains("HTTP 503"));
        assert!(fake.issues()[0].0.contains("tests"));
    }

    /// Its job is known, so nothing new failed and the repair goes on.
    #[test]
    fn a_log_that_cannot_be_read_starts_no_repair_over() {
        let (fake, a) = (Fake::default(), session("a"));
        fake.red(2, "x::bin one");
        assert_eq!(fake.enter(&a.at(0)).entry, Entry::Mine);
        fake.change_claim(|claim| {
            claim.incidents[0].in_repair = true;
            claim.repair = Repair::Verifying {
                merge_commit: commit(3),
            };
        });
        let before = fake.claim().expect("a claim").incidents;
        assert!(before[0].failures[0].display().contains("::"));
        fake.state(|state| state.log_error = Some("HTTP 503"));
        // Nobody can tell now that the other job only repeats the first.
        fake.fail(2, 1, &[("tests", false, "x::bin one"), ("gate", false, "")]);
        assert_eq!(fake.enter(&a.at(60)).entry, Entry::Verifying);
        assert_eq!(fake.claim().expect("a claim").incidents, before);
        fake.state(|state| state.log_error = None);
        fake.green(3);
        let end = fake.enter(&a.at(120));
        assert_eq!((end.entry, end.claim), (Entry::Green, None));
    }

    /// Another workflow's job has no more than its name in common with a known one.
    #[test]
    fn an_unread_failure_of_another_workflow_is_new() {
        let (fake, a) = (Fake::default(), session("a"));
        fake.red(2, "x::bin one");
        assert_eq!(fake.enter(&a.at(0)).entry, Entry::Mine);
        fake.change_claim(|claim| {
            claim.incidents[0].in_repair = true;
            claim.repair = Repair::Verifying {
                merge_commit: commit(3),
            };
        });
        fake.run_at(BESIDE, 2, 1, "completed", Some("failure"));
        fake.fail(BESIDE, 1, &[("tests", false, "y::bin two")]);
        fake.state(|state| state.log_error = Some("HTTP 503"));
        fake.enter(&a.at(60));
        let claim = fake.claim().expect("a claim");
        assert_eq!(claim.incidents.len(), 1);
        assert_eq!(claim.incidents[0].failures.len(), 2);
        assert!(!claim.incidents[0].in_repair);
    }

    /// Where the checks of the commits decide, as on GitLab, it is the same.
    #[test]
    fn a_log_of_a_check_that_cannot_be_read_starts_no_repair_over() {
        let (fake, a) = (Fake::default(), session("a"));
        fake.state(|state| state.checks = checks(3, 100, &["job"]));
        assert_eq!(fake.enter(&a.at(0)).entry, Entry::Mine);
        fake.change_claim(|claim| {
            claim.incidents[0].in_repair = true;
            claim.repair = Repair::Verifying {
                merge_commit: commit(5),
            };
        });
        let before = fake.claim().expect("a claim").incidents;
        assert!(before[0].failures[0].display().contains("unit"));
        fake.state(|state| state.log_error = Some("HTTP 503"));
        assert_eq!(fake.enter(&a.at(60)).entry, Entry::Verifying);
        assert_eq!(fake.claim().expect("a claim").incidents, before);
    }

    #[test]
    fn a_job_that_the_forge_failed_is_run_again_first() {
        let fake = Fake::default();
        let green = checks(3, 100, &[]);
        fake.state(|state| (state.checks, state.broken) = (green, vec!["7".to_owned()]));
        let a = session("a");
        assert_eq!(fake.enter(&a.at(0)).entry, Entry::Unknown);
        assert_eq!(fake.state(|state| state.jobs_retried.clone()), ["7"]);
        // It says nothing of the code, so the others decide.
        fake.state(|state| state.retry = Some(Retry::Refused));
        let refused = fake.enter(&a.at(60));
        assert_eq!(refused.entry, Entry::Green);
        assert!(refused.unread.expect("told").contains("the job 7"));
    }

    #[test]
    fn a_red_check_counts_beside_green_workflows() {
        let fake = Fake::default();
        fake.state(|state| state.checks = checks(3, 100, &["job"]));
        fake.green(3);
        fake.run_at(BESIDE, 3, 1, "completed", Some("success"));
        assert_eq!(fake.enter(&session("a").at(0)).entry, Entry::Mine);
        // The log names what failed in it.
        assert!(fake.issues()[0].0.contains("job: unit"));
    }

    /// Checks that failed at different commits are one repair, each told with its
    /// own commit.
    #[test]
    fn a_check_that_is_red_since_an_earlier_commit_is_of_the_same_claim() {
        let fake = Fake::default();
        let of = |at: u64, name: &str| match checks(at, 100 + at, &[name]) {
            BranchState::Known(own) => own,
            state => panic!("{state:?}"),
        };
        let (mut docs, build) = (of(5, "docs"), of(3, "build"));
        docs.failed.extend(build.failed);
        fake.state(|state| state.checks = BranchState::Known(docs));
        let entered = fake.enter(&session("a").at(0));
        assert_eq!(entered.entry, Entry::Mine);
        assert_eq!(entered.commit, Some(commit(5)));
        assert_eq!(entered.red_commits, [commit(5), commit(3)]);
        let claim = entered.claim.expect("a claim");
        let failures: Vec<_> = (claim.incidents.iter())
            .flat_map(|one| &one.failures)
            .map(claim::Failure::display)
            .collect();
        for name in ["docs", "build"] {
            assert!(
                failures.iter().any(|own| own.contains(name)),
                "{failures:?}"
            );
        }
        assert_eq!(fake.enter(&session("b").at(1)).entry, Entry::Claimed);
    }

    /// Whatever its name, whoever reports it and whether the branch requires it.
    #[test]
    fn all_that_is_red_is_one_claim_of_one_session() {
        let (fake, a, b) = (Fake::default(), session("a"), session("b"));
        fake.red(2, "x::bin one");
        fake.run_at(BESIDE + 1, 2, 1, "completed", Some("failure"));
        fake.fail(BESIDE + 1, 1, &[("Look for weaknesses", false, "")]);
        fake.state(|state| {
            state.checks = checks(2, 100, &["deploy"]);
            // The first issue can't be filed, and the claim keeps the others away.
            state.issue_errors = 1;
        });
        let first = fake.enter(&a.at(0));
        assert_eq!(first.entry, Entry::Mine);
        assert!(first.problem.is_some());
        assert_eq!((first.reds.len(), first.commit), (2, Some(commit(2))));
        assert_eq!(fake.issues().len(), 0);
        let of = |entered: &Entered| {
            let claim = entered.claim.clone().expect("a claim");
            let all = claim.incidents.into_iter();
            all.flat_map(|one| one.workflows.into_keys())
                .collect::<BTreeSet<_>>()
        };
        let second = fake.enter(&b.at(1));
        assert_eq!(second.entry, Entry::Claimed);
        let names = [NAMES[0], NAMES[1], CHECKS].map(str::to_owned);
        assert_eq!(of(&second), BTreeSet::from(names));
        // The next look files them, once each.
        assert_eq!(fake.enter(&a.at(2)).entry, Entry::Mine);
        for (me, entry) in [(&a, Entry::Mine), (&b, Entry::Claimed)] {
            assert_eq!(fake.enter(&me.at(3)).entry, entry);
        }
        let issues = fake.issues();
        assert_eq!(issues.len(), 3);
        for (title, own) in issues {
            assert!(title.starts_with("Emergency main fix"), "{title}");
            assert!(own.open && !own.body.contains("wait"), "{}", own.body);
        }
    }

    /// The look that claims nothing (#10634).
    #[test]
    fn a_look_says_whether_main_is_green_and_changes_nothing() {
        let fake = Fake::default();
        assert_eq!(block_on(is_green(&fake)), Ok(false));
        fake.red(2, "x::bin one");
        assert_eq!(block_on(is_green(&fake)), Ok(false));
        fake.green(3);
        assert_eq!(block_on(is_green(&fake)), Ok(true));
        // One older than the failure on record isn't.
        fake.red(4, "x::bin one");
        fake.enter(&session("a").at(0));
        fake.state(|state| state.runs.retain(|own| own.run.database_id != 4));
        assert_eq!(block_on(is_green(&fake)), Ok(false));
        let before = (fake.claim(), fake.issues().len());
        fake.run(5, 1, "completed", Some("failure"));
        fake.fail(5, 1, &[("tests", true, "")]);
        assert_eq!(block_on(is_green(&fake)), Ok(false));
        assert!(fake.state(|state| state.retries.is_empty()));
        assert_eq!((fake.claim(), fake.issues().len()), before);
    }

    #[test]
    fn an_issue_says_whether_somebody_works_on_it() {
        let (fake, a, b) = (Fake::default(), session("a"), session("b"));
        fake.red(2, "x::bin one");
        fake.enter(&a.at(0));
        let body = || fake.issues()[0].1.body.clone();
        assert!(!issue::is_given_up(&body()));
        let own = Own {
            token: &a.token,
            now: 1,
            waited: 0,
        };
        for _ in 0..2 {
            block_on(give_up(&fake, own)).expect("given up");
            assert!(issue::is_given_up(&body()));
        }
        let given_up = body();
        assert_eq!(given_up.matches("has given it up").count(), 1);
        assert_eq!(fake.enter(&b.at(2)).entry, Entry::Mine);
        assert!(!issue::is_given_up(&body()));
        assert!(body().starts_with(&given_up));
        let again = body();
        fake.enter(&b.at(3));
        assert_eq!(body(), again);
        assert_eq!(fake.issues().len(), 1);
    }

    /// An older larch refuses a record with more than ten workflows.
    #[test]
    fn a_failure_in_many_workflows_fits_into_a_record() {
        let (fake, a) = (Fake::default(), session("a"));
        for id in 1..=12 {
            fake.run_at(id, 1, 1, "completed", Some("failure"));
            fake.fail(id, 1, &[("tests", false, "x::bin one")]);
            fake.state(|state| {
                state.runs[0].run.workflow_name = format!("w{id}");
            });
        }
        let entered = fake.enter(&a.at(0));
        assert_eq!((entered.entry, entered.reds.len()), (Entry::Mine, 12));
        let claim = fake.claim().expect("a record that can be read");
        assert_eq!(claim.incidents[0].workflows.len(), 10);
    }

    #[test]
    fn a_failure_that_turned_green_unrepaired_gets_one_ordinary_issue() {
        let (fake, a, b) = (Fake::default(), session("a"), session("b"));
        fake.red(2, "x::bin one");
        fake.green(3);
        let mut reported = Reported::new();
        assert_eq!(fake.enter_with(&a.at(0), &mut reported).entry, Entry::Green);
        assert_eq!(fake.claim(), None);
        assert_eq!(fake.issues().len(), 1);
        assert!(fake.issues()[0].0.starts_with("[BUG]"));
        // This machine doesn't read it again, and another one finds the issue.
        let reads = fake.state(|state| state.log_reads);
        fake.enter_with(&a.at(1), &mut reported);
        assert_eq!(fake.state(|state| state.log_reads), reads);
        fake.enter(&b.at(1));
        assert_eq!(fake.issues().len(), 1);
        assert_eq!(issue::runs(&fake.issues()[0].1.body).len(), 1);
        // It fails again, in another job, and at the second try of a run.
        fake.run(4, 2, "completed", Some("success"));
        fake.fail(4, 1, &[("other", false, "x::bin one")]);
        fake.enter_with(&a.at(2), &mut reported);
        assert_eq!(fake.issues().len(), 1);
        assert_eq!(issue::runs(&fake.issues()[0].1.body).len(), 2);
        // Another failure is another issue.
        fake.red(5, "x::bin two");
        fake.green(6);
        fake.enter_with(&a.at(3), &mut reported);
        assert_eq!(fake.issues().len(), 2);
    }

    #[test]
    fn a_closed_issue_does_not_hide_a_later_failure() {
        let (fake, a) = (Fake::default(), session("a"));
        fake.red(2, "x::bin one");
        fake.green(3);
        fake.enter(&a.at(0));
        fake.state(|state| state.issues[0].1.open = false);
        fake.enter(&a.at(1));
        assert_eq!(fake.issues().len(), 1);
        fake.red(4, "x::bin one");
        fake.green(5);
        fake.enter(&a.at(2));
        assert_eq!(fake.issues().len(), 2);
    }

    #[test]
    fn an_abandoned_claim_leaves_an_open_ordinary_issue() {
        let (fake, a, b) = (Fake::default(), session("a"), session("b"));
        fake.red(2, "x::bin one");
        fake.enter(&a.at(0));
        fake.green(3);
        // Its owner is at work, and may still find the cause.
        assert_eq!(fake.enter(&b.at(1)).entry, Entry::Green);
        assert!(fake.claim().is_some());
        assert_eq!(fake.enter(&b.at(60 * 60)).entry, Entry::Green);
        assert_eq!(fake.claim(), None);
        let issues = fake.issues();
        assert_eq!(issues.len(), 1);
        assert!(issues[0].1.open && issues[0].0.starts_with("[BUG]"));
    }

    /// A claim of `a` on test one of run 2, whose repair is merged as commit 3.
    fn verifying(a: &Session) -> Fake {
        let fake = Fake::default();
        fake.red(2, "x::bin one");
        fake.enter(&a.at(0));
        fake.change_claim(|claim| {
            claim.incidents[0].in_repair = true;
            claim.repair = Repair::Verifying {
                merge_commit: commit(3),
            };
        });
        fake
    }

    #[test]
    fn a_close_that_failed_is_done_by_whoever_comes_next() {
        let a = session("a");
        let fake = verifying(&a);
        fake.green(4);
        fake.state(|state| state.issue_errors = 1);
        let entered = fake.enter(&a.at(1));
        assert_eq!(entered.entry, Entry::Green);
        assert!(entered.problem.is_some());
        assert!(fake.issues()[0].1.open);
        assert_eq!(fake.enter(&session("b").at(2)).problem, None);
        assert!(!fake.issues()[0].1.open);
        assert_eq!(fake.claim(), None);
    }

    #[test]
    fn an_owner_whose_issue_could_not_be_filed_still_repairs() {
        let (fake, a) = (Fake::default(), session("a"));
        fake.red(2, "x::bin one");
        fake.state(|state| state.issue_errors = 1);
        let entered = fake.enter(&a.at(0));
        assert_eq!(entered.entry, Entry::Mine);
        assert!(entered.problem.is_some() && entered.branch().is_some());
        assert_eq!(fake.enter(&a.at(1)).problem, None);
        assert_eq!(fake.issues().len(), 1);
    }

    #[test]
    fn of_two_issues_filed_at_once_the_first_stays() {
        let (fake, a) = (Fake::default(), session("a"));
        fake.red(2, "x::bin one");
        fake.state(|state| state.is_filed_twice = true);
        fake.enter(&a.at(0));
        let open: Vec<_> = fake.issues().iter().map(|(_, own)| own.open).collect();
        assert_eq!(open, [true, false]);
        assert_eq!(fake.claim().expect("claim").incidents[0].issue, Some(100));
    }

    #[test]
    fn two_issues_that_a_crash_left_become_one_at_the_end() {
        for proven in [true, false] {
            let (a, b) = (session("a"), session("b"));
            let fake = verifying(&a);
            fake.state(|state| {
                let (title, mut own) = state.issues[0].clone();
                own.number = 101;
                state.issues.push((title, own));
            });
            fake.change_claim(|claim| {
                // Nor was the number of the first one recorded.
                claim.incidents[0].issue = None;
                if !proven {
                    claim.repair = Repair::Working;
                }
            });
            fake.green(4);
            assert_eq!(fake.enter(&b.at(2 * 60 * 60)).entry, Entry::Green);
            assert_eq!(fake.claim(), None);
            let issues = fake.issues();
            let open: Vec<_> = issues.iter().map(|(_, own)| own.open).collect();
            assert_eq!(open, [!proven, false]);
            assert_eq!(issues[0].0.contains("without a proven repair"), !proven);
        }
    }

    #[test]
    fn what_a_living_owner_has_claimed_is_not_reported_by_another() {
        let (fake, a, b) = (Fake::default(), session("a"), session("b"));
        fake.red(2, "x::bin one");
        fake.state(|state| state.issue_errors = 1);
        fake.enter(&a.at(0));
        assert_eq!(fake.issues(), []);
        fake.green(3);
        fake.enter(&b.at(1));
        assert_eq!(fake.issues(), []);
        fake.enter(&b.at(60 * 60));
        assert_eq!(fake.issues().len(), 1);
        fake.enter(&session("c").at(60 * 60));
        assert_eq!(fake.issues().len(), 1);
    }

    #[test]
    fn a_failure_that_the_owner_never_wrote_down_is_named_at_the_end() {
        for is_closed in [false, true] {
            for first in ["", "x::bin one"] {
                for is_seen in [false, true] {
                    name_it_at_the_end(is_closed, first, is_seen);
                }
            }
        }
    }

    /// The job fails with test `first`, and then with test one, which is seen
    /// by another session or by none.
    fn name_it_at_the_end(is_closed: bool, first: &'static str, is_seen: bool) {
        let (fake, a, b) = (Fake::default(), session("a"), session("b"));
        let mut reported = Reported::new();
        fake.red(2, first);
        fake.enter(&a.at(0));
        fake.state(|state| state.issues[0].1.open = !is_closed);
        fake.red(3, "x::bin one");
        if is_seen {
            fake.enter_with(&b.at(1), &mut reported);
        }
        fake.green(4);
        for now in [2, 60 * 60 + 2, 60 * 60 + 3] {
            fake.enter_with(&b.at(now), &mut reported);
        }
        let issues = fake.issues();
        let named = |(_, own): &&(String, KnownIssue)| {
            let runs = issue::runs(&own.body);
            own.open && own.body.contains("x::bin one") && runs.iter().any(|own| own.run == 3)
        };
        assert_eq!(issues.iter().filter(named).count(), 1, "{issues:?}");
    }

    /// What can happen to a claimed failure while nobody proves a repair.
    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    enum Event {
        /// A person closes every issue that is open.
        Close,
        /// The owner has been silent for too long.
        End,
        /// The test fails in run 10, and run 11 is green.
        Fail,
    }

    /// While a claim is open nothing is reported, and once it is gone each
    /// failed attempt is. So the later failure is never lost and never filed
    /// twice, whatever comes first and whoever looks in between. Here every
    /// call completes; crashes and races have tests of their own.
    #[test]
    fn a_later_failure_is_reported_once_in_every_order_of_events() {
        use Event::{Close, End, Fail};
        for order in [
            [Close, End, Fail],
            [Close, Fail, End],
            [End, Close, Fail],
            [End, Fail, Close],
            [Fail, Close, End],
            [Fail, End, Close],
        ] {
            for looks in 0..16 {
                later_failure(order, looks);
            }
        }
    }

    /// `looks` has a bit for each moment at which another session enters.
    fn later_failure(order: [Event; 3], looks: u32) {
        let (fake, a, b, c) = (Fake::default(), session("a"), session("b"), session("c"));
        let mut reported = Reported::new();
        let mut now = 0;
        fake.red(2, "x::bin one");
        fake.enter(&a.at(now));
        fake.green(3);
        let mut moment = 0;
        let mut look = |now: i64| {
            if looks & (1 << moment) != 0 {
                fake.enter_with(&b.at(now), &mut reported);
                // Whoever repairs is the only one.
                let entered = fake.enter(&c.at(now));
                assert_ne!(entered.entry, Entry::Mine, "{order:?} {looks:b}");
            }
            moment += 1;
        };
        for event in order {
            now += 1;
            match event {
                Event::Close => fake.state(|state| {
                    for (_, own) in &mut state.issues {
                        own.open = false;
                    }
                }),
                Event::End => now += 60 * 60,
                Event::Fail => {
                    fake.red(10, "x::bin one");
                    look(now);
                    fake.green(11);
                }
            }
            look(now);
        }
        for _ in 0..2 {
            now += 60 * 60;
            fake.enter_with(&c.at(now), &mut reported);
        }
        let (case, issues) = (format!("{order:?} {looks:b}"), fake.issues());
        assert_eq!(fake.claim(), None, "{case}");
        let names_it = |(_, own): &&(String, KnownIssue)| {
            let is_run = issue::runs(&own.body).iter().any(|own| own.run == 10);
            is_run && own.body.contains("x::bin one")
        };
        assert_eq!(
            issues.iter().filter(names_it).count(),
            1,
            "{case}: {issues:#?}"
        );
        let open = issues.iter().filter(|(_, own)| own.open).count();
        assert!(open <= 1, "{case}: {issues:#?}");
        // Whoever closed an issue before the failure doesn't hide it.
        let place = |event| order.iter().position(|own| *own == event);
        if place(Event::Close) < place(Event::Fail) {
            assert_eq!(open, 1, "{case}: {issues:#?}");
        }
    }

    #[test]
    fn a_red_run_that_nobody_saw_before_the_repair_is_covered_by_it() {
        for (runs, count) in [(&[3][..], 1), (&[5], 2), (&[3, 5], 2), (&[5, 7], 2)] {
            let a = session("a");
            let fake = verifying(&a);
            fake.change_claim(|claim| {
                claim.repair = Repair::Verifying {
                    merge_commit: commit(4),
                };
            });
            // Run 3 lacks the repair, and run 5 has it. For run 7 the branch
            // was set back to a commit without it.
            for run in runs {
                fake.red(*run, "x::bin one");
            }
            fake.state(|state| {
                for own in &mut state.runs {
                    if own.run.database_id == 7 {
                        own.run.head_sha = commit(1);
                    }
                }
            });
            fake.green(8);
            assert_eq!(fake.enter(&a.at(1)).entry, Entry::Green);
            let issues = fake.issues();
            assert_eq!(issues.len(), count, "{issues:?}");
            assert!(!issues[0].1.open);
            if runs.contains(&5) {
                let has_run = |own: &Seen| own.run == 5;
                assert!(issue::runs(&issues[1].1.body).iter().any(has_run));
            }
        }
    }

    #[test]
    fn a_record_without_an_owner_holds_up_no_report() {
        let a = session("a");
        let fake = verifying(&a);
        fake.change_claim(|claim| {
            claim.owner = None;
            claim.repair = Repair::Working;
            // The branch was set back, so no run has this repair.
            claim.incidents[0].merge_commits = vec![commit(9)];
        });
        fake.red(3, "x::bin other");
        fake.green(4);
        assert_eq!(fake.enter(&session("b").at(1)).entry, Entry::Green);
        assert!(fake.claim().is_some_and(|claim| claim.owner.is_none()));
        let issues = fake.issues();
        assert_eq!(issues.len(), 2, "{issues:?}");
        assert!(issues[1].1.body.contains("x::bin other"));
    }

    #[test]
    fn an_ordinary_twin_that_a_crash_left_is_closed_at_the_next_report() {
        let (fake, a) = (Fake::default(), session("a"));
        fake.red(2, "x::bin one");
        fake.green(3);
        fake.enter(&a.at(0));
        fake.state(|state| {
            let (title, mut own) = state.issues[0].clone();
            own.number = 101;
            state.issues.push((title, own));
        });
        fake.enter(&session("b").at(1));
        let open: Vec<_> = fake.issues().iter().map(|(_, own)| own.open).collect();
        assert_eq!(open, [true, false]);
    }

    #[test]
    fn a_recorded_issue_that_is_no_longer_larchs_is_replaced() {
        let (fake, a) = (Fake::default(), session("a"));
        fake.red(2, "x::bin one");
        fake.enter(&a.at(0));
        fake.state(|state| state.issues[0].1.body = "something else".to_owned());
        let claim = fake.enter(&a.at(1)).claim.expect("a claim");
        assert_eq!(claim.incidents[0].issue, Some(101));
        assert_eq!(fake.issues()[0].1.body, "something else");
    }

    #[test]
    fn a_later_attempt_of_a_reported_run_is_another_failure() {
        let (fake, a) = (Fake::default(), session("a"));
        let mut reported = Reported::new();
        fake.red(2, "x::bin one");
        fake.green(3);
        fake.enter_with(&a.at(0), &mut reported);
        fake.state(|state| {
            state.issues[0].1.open = false;
            let run = &mut state.runs[1].run;
            assert_eq!(run.database_id, 2);
            run.attempt = 2;
        });
        fake.fail(2, 2, &[("tests", false, "x::bin one")]);
        fake.enter_with(&a.at(1), &mut reported);
        assert_eq!(fake.issues().len(), 2);
    }

    #[test]
    fn a_retry_that_turns_green_proves_nothing_about_a_test_that_failed_before() {
        let (fake, a) = (Fake::default(), session("a"));
        fake.red(2, "x::bin one");
        fake.enter(&a.at(0));
        fake.run(2, 3, "completed", Some("success"));
        fake.fail(2, 2, &[("tests", true, "")]);
        fake.enter(&a.at(1));
        assert!(fake.issues()[0].1.open);
        // Nobody had claimed it: it is reported all the same.
        let other = Fake::default();
        other.run(2, 3, "completed", Some("success"));
        other.fail(2, 1, &[("tests", false, "x::bin one")]);
        other.fail(2, 2, &[("tests", true, "")]);
        assert_eq!(other.enter(&a.at(0)).entry, Entry::Green);
        assert_eq!(other.issues().len(), 1);
    }

    #[test]
    fn a_repair_whose_run_failed_at_github_is_still_being_verified() {
        let a = session("a");
        let fake = verifying(&a);
        fake.run(4, 1, "completed", Some("failure"));
        fake.fail(4, 1, &[("tests", true, "")]);
        for now in 1..3 {
            assert_eq!(fake.enter(&a.at(now)).entry, Entry::Verifying);
        }
        assert_eq!(fake.state(|state| state.retries.len()), 1);
        fake.run(4, 2, "completed", Some("success"));
        assert_eq!(fake.enter(&a.at(3)).entry, Entry::Green);
        assert!(!fake.issues()[0].1.open);
    }

    #[test]
    fn a_retry_that_somebody_else_made_or_github_refuses() {
        for (retry, entry) in [
            (Retry::Already, Entry::Retrying),
            (Retry::Refused, Entry::Mine),
        ] {
            let (fake, a) = (Fake::default(), session("a"));
            fake.run(2, 1, "completed", Some("failure"));
            fake.fail(2, 1, &[("tests", true, "")]);
            fake.state(|state| state.retry = Some(retry));
            assert_eq!(fake.enter(&a.at(0)).entry, entry);
            let asked = fake.state(|state| state.retries.clone());
            assert_eq!(asked, [Seen { run: 2, attempt: 1 }]);
        }
    }

    #[test]
    fn an_attempt_is_reported_when_it_has_ended() {
        let (fake, a) = (Fake::default(), session("a"));
        let mut reported = Reported::new();
        fake.run(2, 2, "in_progress", None);
        fake.fail(2, 1, &[("tests", false, "x::bin one")]);
        fake.green(3);
        fake.enter_with(&a.at(0), &mut reported);
        assert_eq!(fake.issues().len(), 1);
        fake.state(|state| state.runs.retain(|own| own.run.database_id != 3));
        fake.run(2, 2, "completed", Some("failure"));
        fake.fail(2, 2, &[("tests", false, "x::bin two")]);
        fake.green(3);
        fake.enter_with(&a.at(1), &mut reported);
        assert_eq!(fake.issues().len(), 2);
    }

    /// #10724: one job's failure is reported while another shows no end, which fails later.
    #[test]
    fn a_job_that_fails_after_its_attempt_was_reported_is_reported_too() {
        let (fake, a) = (Fake::default(), session("a"));
        let mut reported = Reported::new();
        // Another run's failure of the later job is in the same issue.
        let both = |test| [("tests", false, "x::bin one"), ("late", false, test)];
        fake.red(1, "");
        fake.fail(1, 1, &both(""));
        fake.red(2, "x::bin one");
        fake.green(3);
        fake.state(|state| state.partial.insert(2));
        fake.enter_with(&a.at(0), &mut reported);
        let body = |fake: &Fake| fake.issues()[0].1.body.clone();
        assert_eq!(
            (fake.issues().len(), issue::runs(&body(&fake)).len()),
            (1, 2)
        );
        // Nothing is read or written again while it stays so, whatever the issues show.
        let hidden = fake.state(|state| std::mem::take(&mut state.issues));
        let reads = fake.state(|state| state.log_reads);
        fake.enter_with(&a.at(1), &mut reported);
        assert_eq!(fake.issues(), []);
        assert_eq!(fake.state(|state| state.log_reads), reads);
        fake.state(|state| {
            state.issues = hidden;
            state.partial.clear();
        });
        fake.fail(2, 1, &both("x::bin two"));
        for now in 2..4 {
            fake.enter_with(&a.at(now), &mut reported);
            let titles: Vec<_> = fake.issues().into_iter().map(|own| own.0).collect();
            assert_eq!(titles.len(), 2, "{titles:?}");
            assert!(titles[1].ends_with("late: x::bin two"), "{titles:?}");
            assert!(reported.values().all(Option::is_none));
        }
    }

    #[test]
    fn attempts_that_stay_partial_hold_up_no_other_report() {
        let (fake, a) = (Fake::default(), session("a"));
        for (run, test) in [(1, "x a"), (2, "x b"), (3, "x c"), (4, "x d")] {
            fake.red(run, test);
        }
        fake.green(5);
        fake.state(|state| state.partial.extend([1, 2, 3]));
        let mut reported = Reported::new();
        fake.enter_with(&a.at(0), &mut reported);
        assert_eq!(fake.issues().len(), 3);
        fake.enter_with(&a.at(1), &mut reported);
        assert_eq!(fake.issues().len(), 4);
    }

    #[test]
    fn an_issue_about_a_whole_job_does_not_swallow_a_test() {
        let (fake, a) = (Fake::default(), session("a"));
        fake.run(2, 1, "completed", Some("failure"));
        fake.fail(2, 1, &[("tests", false, "")]);
        fake.green(3);
        fake.enter(&a.at(0));
        fake.red(4, "x::bin one");
        fake.green(5);
        fake.enter(&a.at(1));
        let titles: Vec<_> = fake.issues().into_iter().map(|(title, _)| title).collect();
        assert_eq!(titles.len(), 2, "{titles:?}");
        assert!(titles[1].ends_with("tests: x::bin one"), "{titles:?}");
    }

    #[test]
    fn many_old_failures_are_reported_over_several_calls() {
        let (fake, a) = (Fake::default(), session("a"));
        for run in 1..=5 {
            fake.run(run, 1, "completed", Some("failure"));
            let test = ["x a", "x b", "x c", "x d", "x e"][usize::try_from(run).expect("run") - 1];
            fake.fail(run, 1, &[("tests", false, test)]);
        }
        fake.green(6);
        let mut reported = Reported::new();
        fake.enter_with(&a.at(0), &mut reported);
        assert_eq!((fake.issues().len(), reported.len()), (3, 3));
        assert!(fake.issues()[0].0.ends_with("x a"));
        fake.enter_with(&a.at(1), &mut reported);
        assert_eq!(fake.issues().len(), 5);
    }

    #[test]
    fn what_a_job_about_secrets_wrote_is_not_read() {
        let (fake, a) = (Fake::default(), session("a"));
        fake.run(2, 1, "completed", Some("failure"));
        fake.fail(
            2,
            1,
            &[
                ("Secret scan", false, "x::bin a"),
                ("tests", false, "x::bin b"),
            ],
        );
        fake.enter(&a.at(0));
        assert_eq!(fake.state(|state| state.logged.clone()), ["tests"]);
        let title = &fake.issues()[0].0;
        assert!(title.contains("Secret scan (+1)"), "{title}");
    }

    #[test]
    fn who_may_not_write_is_told_and_files_nothing() {
        let (fake, a) = (Fake::default(), session("a"));
        fake.red(2, "x::bin one");
        fake.state(|state| state.is_reader = true);
        assert_eq!(fake.enter(&a.at(0)).entry, Entry::Refused);
        assert_eq!(fake.issues(), []);
    }

    #[test]
    fn a_record_that_this_larch_cannot_read_is_left_alone() {
        let (fake, a) = (Fake::default(), session("a"));
        fake.red(2, "x::bin one");
        let stored = StoredClaim {
            commit: "c".to_owned(),
            text: "{\"version\":2}".to_owned(),
        };
        fake.state(|state| state.claim = Some(stored.clone()));
        let error = block_on(enter(&fake, &a.at(0), &|_| false, &mut Reported::new()))
            .expect_err("unknown");
        assert_eq!(error.kind, FailureKind::Other);
        assert_eq!(fake.state(|state| state.claim.clone()), Some(stored));
        let _: Failure = error;
    }
}
