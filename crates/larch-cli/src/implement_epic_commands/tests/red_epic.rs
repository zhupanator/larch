//! A whole epic of protocol 3 (#10617) that meets a red default branch, by the calls
//! of the installed brief.
#[cfg(test)]
mod red_epic_tests {
    use super::super::{
        check, names,
        recovering::recovering_tests::Says,
        session_command::session_command_tests::Host,
        whole_epic::whole_epic_tests::{Plot, Whole},
    };
    use crate::{
        implement_epic_commands::{binding::Pace, bindings::set_test_var, ledger::LEDGER},
        red_main_commands::{TEST_ENTER, TEST_GREEN, TEST_OPEN},
    };
    use larch_core::{
        ENV_CLAUDE_PID, ENV_LARCH_CLAUDE_PID, WorkflowRun,
        implement_epic::{
            ci::{Check, CheckState, Conclusion},
            forge::{DefaultCi, ForgeKind, RunFuture},
        },
        red_main::{
            checks::{judge, of_pipeline},
            claim::{Claim, ClaimWrite, Me, Repair, Seen, Skill, StoredClaim, short_hash},
            enter::{
                ChangeNow, Checked, FailedJob, KnownIssue, PushRun, Reach, RepairForge, Retry,
                enter, is_green,
            },
            land::{Own, give_up},
        },
    };
    use larch_test_support::{FAKE_CHILD_PID, FAKE_DAEMON_PID};
    use std::{
        collections::BTreeSet,
        fs,
        pin::pin,
        rc::Rc,
        sync::{Arc, Mutex},
        task::{Context, Poll, Waker},
    };

    /// The names of the workflows, or of the jobs, of a repository that has none of
    /// larch's.
    const NAMES: [&str; 2] = ["Ship it", "Proofs of strength"];

    /// The default branch of every project, as the forge shows it. The second of
    /// [`NAMES`] is red there, and no merge needs it.
    #[derive(Default)]
    struct Shown {
        is_gitlab: bool,
        red: bool,
        /// The newest commit, by whose number its runs go too.
        newest: u64,
        /// What an earlier look read of it, the newest first.
        runs: Vec<PushRun>,
        pipelines: Vec<(String, Vec<Check>)>,
        claim: Option<StoredClaim>,
        writes: u32,
        issues: Vec<KnownIssue>,
        /// Who asked, once each.
        asked: Vec<String>,
    }

    /// A forge that answers `red-main` about it.
    #[derive(Clone, Default)]
    struct Branch(Arc<Mutex<Shown>>);

    fn commit(number: u64) -> String {
        format!("{number:040}")
    }

    fn done<'a, T: Send + 'a>(value: T) -> RunFuture<'a, T> {
        Box::pin(std::future::ready(Ok(value)))
    }

    impl Branch {
        /// The branch of a repository on `kind`.
        fn new(kind: ForgeKind, red: bool) -> Self {
            let branch = Self::default();
            branch.state(|own| own.is_gitlab = kind == ForgeKind::GitLab);
            branch.merges(red);
            branch
        }

        fn state<T>(&self, use_it: impl FnOnce(&mut Shown) -> T) -> T {
            use_it(&mut self.0.lock().expect("the branch"))
        }

        /// A merge, which leaves the branch `red` or not.
        fn merges(&self, red: bool) {
            self.state(|own| {
                own.newest += 1;
                own.red = red;
                let (id, sha) = (own.newest, commit(own.newest));
                if own.is_gitlab {
                    let job = |name: &str, failed: bool, required: bool| {
                        let mut job = check(name, Conclusion::Success);
                        if failed {
                            job.state = CheckState::Done(Conclusion::Failure);
                        }
                        job.completed = Some(1_000 + i64::try_from(id).expect("a time"));
                        job.required = required;
                        job
                    };
                    let pipeline = DefaultCi {
                        status: if red { "failed" } else { "success" }.to_owned(),
                        checks: vec![
                            job(NAMES[0], false, true),
                            job(NAMES[1], red, true),
                            // It may fail, and always does.
                            job("advice", true, false),
                        ],
                        ..DefaultCi::default()
                    };
                    own.pipelines.insert(0, (sha, of_pipeline(pipeline)));
                    return;
                }
                for (at, name) in (0..).zip(NAMES) {
                    let conclusion = if red && at == 1 { "failure" } else { "success" };
                    let run = WorkflowRun {
                        database_id: id * 10 + at,
                        status: "completed".to_owned(),
                        conclusion: Some(conclusion.to_owned()),
                        head_sha: sha.clone(),
                        event: "push".to_owned(),
                        workflow_name: name.to_owned(),
                        attempt: 1,
                    };
                    let run = PushRun {
                        run,
                        is_recent: true,
                    };
                    own.runs.insert(0, run);
                }
            });
        }

        /// Whoever has the claim merges its repair, whose jobs are good.
        fn repaired(&self) {
            self.state(|own| {
                let stored = own.claim.as_ref().expect("a claim");
                let mut claim = Claim::parse(&stored.text).expect("a record");
                for incident in &mut claim.incidents {
                    incident.in_repair = true;
                }
                claim.repair = Repair::Verifying {
                    merge_commit: commit(own.newest + 1),
                };
                own.stores(&claim.render().expect("a record"));
            });
            self.merges(false);
        }

        fn asked(&self) -> usize {
            self.state(|own| own.asked.len())
        }

        /// The titles aren't kept, so by number: whether each issue is open.
        fn open(&self) -> Vec<bool> {
            self.state(|own| own.issues.iter().map(|issue| issue.open).collect())
        }
    }

    impl Shown {
        fn stores(&mut self, text: &str) {
            self.writes += 1;
            self.claim = Some(StoredClaim {
                commit: format!("record {}", self.writes),
                text: text.to_owned(),
            });
        }
    }

    impl RepairForge for Branch {
        fn repository(&self) -> &'static str {
            "a/shop"
        }

        fn runs(&self) -> RunFuture<'_, Vec<PushRun>> {
            done(self.state(|own| own.runs.clone()))
        }

        fn checks(&self, _: Reach) -> RunFuture<'_, Checked> {
            done(self.state(|own| Checked {
                names: BTreeSet::new(),
                state: judge(&own.pipelines),
                unread: None,
            }))
        }

        fn check_log<'a>(&'a self, _: &'a Check) -> RunFuture<'a, Option<String>> {
            done(None)
        }

        fn failed_jobs(&self, _: Seen) -> RunFuture<'_, Vec<FailedJob>> {
            done(vec![FailedJob {
                name: "proof".to_owned(),
                is_infra: false,
            }])
        }

        fn log<'a>(&'a self, _: Seen, _: &'a [String]) -> RunFuture<'a, Option<String>> {
            done(None)
        }

        fn retry(&self, _: Seen) -> RunFuture<'_, Retry> {
            done(Retry::Refused)
        }

        fn change(&self, _: u64) -> RunFuture<'_, ChangeNow> {
            done(ChangeNow::Closed)
        }

        fn contains<'a>(&'a self, commit: &'a str, contained: &'a str) -> RunFuture<'a, bool> {
            done(contained <= commit)
        }

        fn read_claim(&self) -> RunFuture<'_, Option<StoredClaim>> {
            done(self.state(|own| own.claim.clone()))
        }

        fn write_claim<'a>(
            &'a self,
            before: Option<&'a str>,
            after: Option<&'a str>,
            _: &'a str,
        ) -> RunFuture<'a, ClaimWrite> {
            done(self.state(|own| {
                if own.claim.as_ref().map(|own| own.commit.as_str()) != before {
                    return ClaimWrite::Lost;
                }
                match after {
                    Some(text) => own.stores(text),
                    None => own.claim = None,
                }
                ClaimWrite::Written
            }))
        }

        fn issues(&self) -> RunFuture<'_, Vec<KnownIssue>> {
            done(self.state(|own| own.issues.clone()))
        }

        fn newest_issues(&self) -> RunFuture<'_, Vec<KnownIssue>> {
            RepairForge::issues(self)
        }

        fn issue(&self, number: u64) -> RunFuture<'_, Option<KnownIssue>> {
            done(self.state(|own| {
                let mut all = own.issues.iter();
                all.find(|issue| issue.number == number).cloned()
            }))
        }

        fn create_issue<'a>(&'a self, _: &'a str, body: &'a str) -> RunFuture<'a, u64> {
            done(self.state(|own| {
                let number = 100 + own.issues.len() as u64;
                own.issues.push(KnownIssue {
                    number,
                    open: true,
                    body: body.to_owned(),
                });
                number
            }))
        }

        fn add_to_issue<'a>(&'a self, _: u64, _: Option<&'a str>, _: &'a str) -> RunFuture<'a, ()> {
            done(())
        }

        fn close_issue<'a>(&'a self, number: u64, _: bool, _: &'a str) -> RunFuture<'a, ()> {
            self.state(|own| {
                let mut all = own.issues.iter_mut();
                let issue = all.find(|issue| issue.number == number).expect("an issue");
                issue.open = false;
            });
            done(())
        }
    }

    /// Have the forge answer about `branch` as `red-main` reads it there.
    fn answers(branch: &Branch) {
        let shown = branch.clone();
        TEST_OPEN.set(Some(Rc::new(move |number| {
            let is_it = |own: &KnownIssue| own.number == number && own.open;
            shown.state(|own| own.issues.iter().any(is_it))
        })));
        let shown = branch.clone();
        TEST_GREEN.set(Some(Rc::new(move || {
            let mut context = Context::from_waker(Waker::noop());
            match pin!(is_green(&shown)).poll(&mut context) {
                Poll::Ready(answer) => answer.expect("an answer"),
                Poll::Pending => panic!("the branch waits"),
            }
        })));
        let branch = branch.clone();
        let look = move |_: &str, token: &str| {
            branch.state(|own| {
                if !own.asked.iter().any(|it| it == token) {
                    own.asked.push(token.to_owned());
                }
            });
            let me = Me {
                token,
                skill: Skill::ImplementEpic,
                may_merge: true,
                owner_gone: false,
                incident: &short_hash(&format!("{} of {token}", branch.state(|own| own.newest))),
                now: 1_000,
            };
            let mut reported = BTreeSet::new();
            let mut entered = pin!(enter(&branch, &me, &|_| false, &mut reported));
            let mut context = Context::from_waker(Waker::noop());
            // The branch answers at once.
            let Poll::Ready(entered) = entered.as_mut().poll(&mut context) else {
                panic!("it waits");
            };
            entered.expect("an answer")
        };
        TEST_ENTER.set(Some(Rc::new(look)));
    }

    /// Give the calls that follow the variables of a real one: those that the host sets
    /// for a session of process `pid`, and those that the brief writes before it.
    fn called_by(whole: &Whole, pid: i32) {
        const LAUNCHER: &str = "\"${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh\" implement-epic ";
        let pid = pid.to_string();
        set_test_var(ENV_CLAUDE_PID, &pid);
        let text = whole.text();
        let calls = text.lines().filter_map(|it| it.split_once(LAUNCHER));
        let calls = calls.filter(|(_, call)| *call == "session --run <run>");
        let before: Vec<&str> = calls.map(|(before, _)| before).collect();
        assert_eq!(before.len(), 1, "one call of `session`");
        for given in before[0].split_whitespace() {
            assert_eq!(given, "LARCH_CLAUDE_PID=\"$PPID\"");
            set_test_var(ENV_LARCH_CLAUDE_PID, &pid);
        }
    }

    fn a_red_branch_is_repaired(kind: ForgeKind) {
        let app = names(kind).app;
        let whole = Whole::new(kind, &[("s1", app, "")], Plot::default());
        let branch = Branch::new(kind, true);
        answers(&branch);
        called_by(&whole, FAKE_DAEMON_PID);
        *whole.halts.borrow_mut() = Box::new(|it| it.starts_with("action start "));
        let lines = whole.goes();
        assert_eq!(lines[0], "action start @red-main.1", "{lines:?}");
        let described = format!("red-main {app}");
        assert!(lines.contains(&format!("description {described}")));
        assert!(lines.contains(&"agent-type general-purpose".to_owned()));
        // What its prompt has it follow is installed.
        let prompt = lines.iter().find(|it| it.starts_with("prompt "));
        let steps = format!("{}/skills/shared/red-main.md", whole.host.root);
        assert!(prompt.is_some_and(|it| it.contains(&format!("follow {steps} "))));
        // An agent's Bash has no variable of the plugin, which the commands there name.
        let launcher = format!(
            "with \"{}/scripts/larch.sh\" as the launcher",
            whole.host.root
        );
        assert!(prompt.is_some_and(|it| it.contains(&launcher)));
        assert!(fs::read_to_string(steps).is_ok());
        // It gives `enter` the skill by the name that the command takes (#10667).
        let (_, skill) = prompt
            .and_then(|it| it.split_once("--skill "))
            .expect("a skill");
        let skill = skill.split(' ').next().expect("its name");
        let call = ["larch", "red-main", "enter", "--skill", skill];
        let taken = <crate::Cli as clap::CommandFactory>::command().try_get_matches_from(call);
        assert!(taken.is_ok(), "{skill}");

        // One claim and one issue. Its project's step waits for it, as the branch
        // was red when the run began, and no second one starts.
        assert_eq!(branch.open(), [true]);
        whole.host.agent("id-red", &described, Says::Working);
        let words = ["--started", "@red-main.1", "--agent", "id-red"];
        assert_eq!(whole.host.after(&words), "wait -");
        assert_eq!(whole.host.next(), "wait -");
        whole.waits.set(whole.waits.get() + 2);
        assert!(!whole.host.run.dir.join("steps/s1").exists());

        branch.repaired();
        whole.host.agent("id-red", &described, Says::Ended);
        *whole.halts.borrow_mut() = Box::new(|_| false);
        let lines = whole.goes();
        assert_eq!(lines[0], "action end phase-done", "{lines:?}");
        whole.finishes();
        let acts = whole.acts.borrow();
        assert!(!acts.iter().any(|it| it.contains("red-main")), "{acts:?}");
        assert_eq!((branch.asked(), branch.open()), (1, vec![false]));
    }

    /// One session repairs a failure after another, each proven green (#10634). One
    /// whose repairs fail is given up, and the next, after a green branch, is
    /// repaired again.
    fn every_failure_has_its_own_tries(kind: ForgeKind) {
        let app = names(kind).app;
        let whole = Whole::new(kind, &[("s1", app, "")], Plot::default());
        let branch = Branch::new(kind, true);
        answers(&branch);
        called_by(&whole, FAKE_DAEMON_PID);
        *whole.halts.borrow_mut() = Box::new(|it| it.starts_with("action start @red"));
        let repair = |number: u32| {
            let lines = whole.goes();
            assert_eq!(lines[0], format!("action start @red-main.{number}"));
            let id = format!("id-red-{number}");
            let described = match number {
                1 => format!("red-main {app}"),
                _ => format!("red-main {app} {number}"),
            };
            whole.host.agent(&id, &described, Says::Working);
            let request = format!("@red-main.{number}");
            let words = ["--started", &request, "--agent", &id];
            whole.host.after(&words);
            (id, described)
        };
        let ends =
            |(id, described): (String, String)| whole.host.agent(&id, &described, Says::Ended);
        for number in 1..=3 {
            let agent = repair(number);
            branch.repaired();
            // The session looks while the agent ends.
            whole.host.call(&[]);
            ends(agent);
            branch.merges(true);
        }
        ends(repair(4));
        ends(repair(5));
        let lines = whole.host.call(&[]);
        assert_eq!(lines[0], "action judge red-main", "{lines:?}");
        assert!(lines[1].contains("after 2 repairs"), "{lines:?}");
        let left = format!("{app}\n");
        whole.host.run.write("red-main-left", &left).expect("left");
        let token = branch.state(|own| own.asked[0].clone());
        let own = Own {
            token: &token,
            now: 1_000,
            waited: 0,
        };
        let given_up = pin!(give_up(&branch, own));
        let mut context = Context::from_waker(Waker::noop());
        assert!(given_up.poll(&mut context).is_ready());
        assert!(!whole.host.next().contains("red-main"));
        assert_eq!(branch.open(), [false, false, false, true]);
        // A person repairs it, and its issue stays open.
        branch.merges(false);
        whole.host.call(&[]);
        branch.merges(true);
        let agent = repair(6);
        assert_eq!(branch.open(), [false, false, false, true, true]);
        branch.repaired();
        whole.host.call(&[]);
        ends(agent);
        assert_eq!(branch.open(), [false, false, false, true, false]);
    }

    #[test]
    fn every_failure_has_its_own_tries_on_github() {
        every_failure_has_its_own_tries(ForgeKind::GitHub);
    }

    #[test]
    fn every_failure_has_its_own_tries_on_gitlab() {
        every_failure_has_its_own_tries(ForgeKind::GitLab);
    }

    /// Whether a landing of `step` has merged it.
    fn has_landed(plot: &Mutex<Plot>, step: &str) -> bool {
        let landed = format!("land {step}");
        let plot = plot.lock().expect("the plot");
        plot.calls.contains(&landed)
    }

    /// The first merge of the run turns the branch red: a repair works beside the
    /// other steps, whose starts, reviews and landings go on.
    fn a_branch_that_turns_red_holds_nothing(kind: ForgeKind) {
        let app = names(kind).app;
        let steps = [("s1", app, ""), ("s2", app, "s1")];
        let whole = Whole::answered("red_epic", kind, &steps, Plot::default());
        let branch = Branch::new(kind, false);
        answers(&branch);
        called_by(&whole, FAKE_DAEMON_PID);
        let (own, plot) = (branch.clone(), whole.plot.clone());
        *whole.halts.borrow_mut() = Box::new(move |it| {
            if it.starts_with("after s1:") && has_landed(&plot, "s1") && !own.state(|own| own.red) {
                own.merges(true);
            }
            it.starts_with("action start @red-main")
        });
        assert_eq!(whole.goes()[0], "action start @red-main.1");
        let described = format!("red-main {app}");
        whole.host.agent("id-red", &described, Says::Working);
        let words = ["--started", "@red-main.1", "--agent", "id-red"];
        let mut lines = whole.host.call(&words);
        assert_eq!(lines[0], "action start s2.1");

        // All that is left is done while that agent works. Then the session waits
        // for it alone, and doesn't end.
        let plot = whole.plot.clone();
        *whole.halts.borrow_mut() = Box::new(move |it| {
            assert!(!it.starts_with("action start @red-main"), "a second repair");
            it.starts_with("action end") || (it == "action wait -" && has_landed(&plot, "s2"))
        });
        loop {
            lines = whole.goes_on(lines);
            assert_eq!(lines[0], "action wait -", "{lines:?}");
            whole.waits.set(whole.waits.get() + 1);
            if whole.host.live_jobs().is_empty() {
                break;
            }
            whole.runs_jobs();
            lines = whole.host.call(&[]);
        }
        assert_eq!(branch.open(), [true]);

        branch.repaired();
        whole.host.agent("id-red", &described, Says::Ended);
        *whole.halts.borrow_mut() = Box::new(|_| false);
        assert_eq!(whole.goes()[0], "action end phase-done");
        assert_eq!(branch.open(), [false]);
        whole.finishes();
    }

    #[test]
    fn a_branch_that_turns_red_holds_nothing_on_github() {
        a_branch_that_turns_red_holds_nothing(ForgeKind::GitHub);
    }

    #[test]
    fn a_branch_that_turns_red_holds_nothing_on_gitlab() {
        a_branch_that_turns_red_holds_nothing(ForgeKind::GitLab);
    }

    /// The first session is taken over while it claims the repair: it starts none.
    #[test]
    fn a_session_that_is_taken_over_while_it_claims_repairs_nothing() {
        let app = names(ForgeKind::GitHub).app;
        let mut whole = Whole::new(ForgeKind::GitHub, &[("s1", app, "")], Plot::default());
        called_by(&whole, FAKE_DAEMON_PID);
        let branch = Branch::new(ForgeKind::GitHub, false);
        answers(&branch);
        *whole.halts.borrow_mut() = Box::new(|it| it.starts_with("action start "));
        assert_eq!(whole.goes()[0], "action start s1.1");
        let ledger = whole.host.looped.dir().join(LEDGER);
        let alone = fs::read_to_string(&ledger).expect("the ledger");
        let first = (whole.host.run.clone(), whole.handle.clone());
        whole.takes_over();
        let taken = fs::read_to_string(&ledger).expect("the ledger");
        whole.in_session(first);
        // The loop's own record of it comes only while the first session asks.
        fs::write(&ledger, alone).expect("the ledger");
        branch.merges(true);
        let enter = TEST_ENTER.take().expect("an answer");
        let enter = move |project: &str, token: &str| {
            fs::write(&ledger, &taken).expect("the ledger");
            enter(project, token)
        };
        TEST_ENTER.set(Some(Rc::new(enter)));
        let refused = whole.host.call_at(&Pace::fake(Host::now()), &[]);
        let refused = refused.map(drop).expect_err("the first session goes on");
        assert_eq!(refused, "session 1 has ended: nothing was started");
        assert!(branch.state(|own| own.claim.is_some()), "it asked nothing");
        assert!(!whole.host.run.dir.join("red-main").exists());
    }

    #[test]
    fn a_red_branch_is_repaired_first_on_github() {
        a_red_branch_is_repaired(ForgeKind::GitHub);
    }

    #[test]
    fn a_red_branch_is_repaired_first_on_gitlab() {
        a_red_branch_is_repaired(ForgeKind::GitLab);
    }

    /// Another session has the claim: this one goes on, and repairs nothing.
    #[test]
    fn a_branch_that_another_session_repairs_gets_no_second_repair() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let app = names(kind).app;
            let branch = Branch::new(kind, true);
            for (pid, starts) in [
                (FAKE_DAEMON_PID, "action start @red-main.1"),
                (FAKE_CHILD_PID, "action start s1.1"),
            ] {
                let whole = Whole::new(kind, &[("s1", app, "")], Plot::default());
                answers(&branch);
                called_by(&whole, pid);
                *whole.halts.borrow_mut() = Box::new(|it| it.starts_with("action start "));
                assert_eq!(whole.goes()[0], starts);
            }
            assert_eq!((branch.asked(), branch.open()), (2, vec![true]));
        }
    }
}
