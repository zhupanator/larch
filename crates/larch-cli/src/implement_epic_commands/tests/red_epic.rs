//! A whole epic of protocol 3 (#10617) that meets a red default branch, by the calls
//! of the installed brief.
#[cfg(test)]
pub(in crate::implement_epic_commands) mod red_epic_tests {
    use super::super::{
        check, names,
        recovering::recovering_tests::Says,
        session_command::session_command_tests::Host,
        whole_epic::whole_epic_tests::{Plot, Whole},
    };
    use crate::{
        implement_epic_commands::{
            binding::Pace,
            bindings::{larch_state_dir, set_test_var},
            deciding_alone,
            ledger::LEDGER,
            recovering,
            red_main::note_given_up,
            session_command::repair_id,
            session_requests::{red_dir, requests_of},
        },
        red_main_commands::{
            RedMainCommand, TEST_REAL_PROCESSES, TEST_REPAIRS, agree, enter_for_epic,
            give_to_agent, told,
        },
    };
    use clap::Parser;
    use larch_core::{
        ENV_CLAUDE_PID, ENV_LARCH_CLAUDE_PID, ProcessBirthIdentity, RecordedProcessIdentity,
        WorkflowRun,
        env::XDG_STATE_HOME,
        implement_epic::{
            ci::{Check, CheckState, Conclusion},
            forge::{DefaultCi, ForgeKind, RunFuture},
            requests::{Cause, How, Request},
        },
        red_main::{
            checks::{judge, of_pipeline},
            claim::{Change, Claim, ClaimWrite, Repair, Seen, StoredClaim},
            enter::{
                ChangeNow, Checked, Entry, FailedJob, FailedJobs, KnownIssue, PushRun, Reach,
                RepairForge, Retry,
            },
            land::{Checks, LandForge, Look, Merge, Obstacle, Own, Stopped, give_up, refused},
        },
    };
    use larch_test_support::{FAKE_CHILD_PID, FAKE_DAEMON_PID};
    use std::{
        collections::BTreeSet,
        fs,
        os::unix::{fs::PermissionsExt as _, process::parent_id},
        path::{Path, PathBuf},
        pin::pin,
        process::id,
        sync::{Arc, Mutex},
        task::{Context, Waker},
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
        /// The sessions that owned the claim, by their tokens.
        owners: BTreeSet<String>,
        /// How often the claim was read.
        looks: usize,
        /// What happens while the claim is read next.
        meanwhile: Option<Box<dyn FnOnce() + Send>>,
        /// The head of the repair's open pull request.
        change: Option<String>,
        /// The merge queue has it.
        is_queued: bool,
        obstacle: Option<Obstacle>,
        /// How many approvals it owes.
        owed: usize,
    }

    /// A forge that answers `red-main` about it.
    #[derive(Clone, Default)]
    pub(in crate::implement_epic_commands) struct DefaultBranch(Arc<Mutex<Shown>>);

    fn commit(number: u64) -> String {
        format!("{number:040}")
    }

    fn done<'a, T: Send + 'a>(value: T) -> RunFuture<'a, T> {
        Box::pin(std::future::ready(Ok(value)))
    }

    impl DefaultBranch {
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

        /// Whether a session has the claim now.
        fn is_claimed(&self) -> bool {
            let claim = self.state(|own| own.claim.clone());
            claim.is_some_and(|own| Claim::parse(&own.text).is_some_and(|own| own.owner.is_some()))
        }

        fn owners(&self) -> usize {
            self.state(|own| own.owners.len())
        }

        /// The titles aren't kept, so by number: whether each issue is open.
        fn open(&self) -> Vec<bool> {
            self.state(|own| own.issues.iter().map(|issue| issue.open).collect())
        }
    }

    impl Shown {
        fn stores(&mut self, text: &str) {
            let owner = Claim::parse(text).and_then(|claim| claim.owner);
            self.owners.extend(owner.map(|owner| owner.token));
            self.writes += 1;
            self.claim = Some(StoredClaim {
                commit: format!("record {}", self.writes),
                text: text.to_owned(),
            });
        }
    }

    impl RepairForge for DefaultBranch {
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
                ..Checked::default()
            }))
        }

        fn check_log<'a>(&'a self, _: &'a Check) -> RunFuture<'a, Option<String>> {
            done(None)
        }

        fn failed_jobs(&self, _: Seen) -> RunFuture<'_, FailedJobs> {
            let job = FailedJob {
                name: "proof".to_owned(),
                is_infra: false,
            };
            done(FailedJobs {
                jobs: vec![job],
                is_partial: false,
            })
        }

        fn log<'a>(&'a self, _: Seen, _: &'a [String]) -> RunFuture<'a, Option<String>> {
            done(None)
        }

        fn retry(&self, _: Seen) -> RunFuture<'_, Retry> {
            done(Retry::Refused)
        }

        fn change(&self, _: u64) -> RunFuture<'_, ChangeNow> {
            let head = self.state(|own| own.change.clone());
            done(head.map_or(ChangeNow::Closed, |head| ChangeNow::Open { head }))
        }

        fn contains<'a>(&'a self, commit: &'a str, contained: &'a str) -> RunFuture<'a, bool> {
            done(contained <= commit)
        }

        fn read_claim(&self) -> RunFuture<'_, Option<StoredClaim>> {
            if let Some(meanwhile) = self.state(|own| own.meanwhile.take()) {
                meanwhile();
            }
            done(self.state(|own| {
                own.looks += 1;
                own.claim.clone()
            }))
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

    /// Every pull request is the one of the repair, and it is good.
    impl LandForge for DefaultBranch {
        fn look(&self, _: u64, _: Option<u64>) -> RunFuture<'_, Look> {
            done(self.state(|own| {
                let stored = own.claim.as_ref().expect("a claim");
                let claim = Claim::parse(&stored.text).expect("a record");
                Look {
                    now: ChangeNow::Open {
                        head: own.change.clone().expect("a change"),
                    },
                    branch: claim.branch().expect("a branch"),
                    is_ours: true,
                    is_draft: false,
                    is_queued: own.is_queued,
                    obstacle: own.obstacle.clone(),
                    checks: Checks::Passed,
                }
            }))
        }

        fn leave_queue(&self, _: u64) -> RunFuture<'_, ()> {
            self.state(|own| own.is_queued = false);
            done(())
        }

        fn owes_approval(&self, _: u64) -> RunFuture<'_, bool> {
            done(self.state(|own| own.owed > 0))
        }

        fn merge<'a>(&'a self, _: u64, _: &'a str, stopped: Stopped<'a>) -> RunFuture<'a, Merge> {
            if let Some(merge) = refused(stopped).transpose() {
                return Box::pin(std::future::ready(merge));
            }
            if self.state(|own| own.owed > 0) {
                return done(Merge::Refused("a review is required".to_owned()));
            }
            self.merges(false);
            done(self.state(|own| Merge::Merged {
                commit: commit(own.newest),
            }))
        }
    }

    /// Have the forge answer about `branch`, whoever asks by whatever command.
    fn answers(branch: &DefaultBranch) {
        TEST_REPAIRS.set(Some(Arc::new(branch.clone())));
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
        let branch = DefaultBranch::new(kind, true);
        answers(&branch);
        // The session's process is looked up as in a real run, also while the forge
        // is asked: each look after the claim does that (#10666).
        TEST_REAL_PROCESSES.set(true);
        called_by(&whole, i32::try_from(id()).expect("a process"));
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
        assert_eq!((branch.owners(), branch.open()), (1, vec![false]));
    }

    /// The session of process `pid` ends, and its number goes to a later process.
    fn ends(pid: u32) {
        let sessions = larch_state_dir().expect("a directory").join("red-main");
        let mut ended = 0;
        for repository in fs::read_dir(sessions).expect("the repositories") {
            let repository = repository.expect("a repository").path();
            for file in fs::read_dir(repository).expect("the sessions") {
                let file = file.expect("a session").path();
                let text = fs::read_to_string(&file).unwrap_or_default();
                let Ok(mut own) = serde_json::from_str::<RecordedProcessIdentity>(&text) else {
                    continue;
                };
                if u32::try_from(own.pid) == Ok(pid) {
                    own.birth_identity = Some(ProcessBirthIdentity::Darwin {
                        seconds: 1,
                        microseconds: 1,
                    });
                    fs::write(file, serde_json::to_string(&own).expect("text")).expect("a file");
                    ended += 1;
                }
            }
        }
        assert_eq!(ended, 1);
    }

    #[derive(Parser)]
    struct Line {
        #[command(subcommand)]
        command: RedMainCommand,
    }

    /// The calls that follow are of the session of process `pid`.
    fn session_of(pid: u32) {
        for name in [ENV_CLAUDE_PID, ENV_LARCH_CLAUDE_PID] {
            set_test_var(name, &pid.to_string());
        }
    }

    /// The first line that `red-main` prints for `words` in the session of process `pid`.
    fn red_main(pid: u32, words: &[&str]) -> String {
        session_of(pid);
        let line = [&["red-main"], words, &["--repo", "a/shop"]].concat();
        let line = Line::try_parse_from(line).expect("a command");
        let text = told(&line.command);
        println!("{text}");
        text.lines().next().expect("a line").to_owned()
    }

    const ENTER: [&str; 4] = ["enter", "--skill", "implement", "--may-merge"];

    /// What a repair's agent and other sessions call, each of a process that lives or not,
    /// which the commands look up while they talk to the forge (#10666).
    #[test]
    fn the_commands_of_a_repair_know_who_lives() {
        let home = tempfile::tempdir().expect("a directory");
        set_test_var(XDG_STATE_HOME, &home.path().display().to_string());
        TEST_REAL_PROCESSES.set(true);
        let branch = DefaultBranch::new(ForgeKind::GitHub, true);
        answers(&branch);
        let (first, own) = (parent_id(), id());
        for _ in 0..2 {
            assert_eq!(red_main(first, &ENTER), "RED_MAIN=mine");
        }
        assert_eq!(red_main(own, &ENTER), "RED_MAIN=claimed");
        // Nobody waits an hour for a session that has surely ended.
        ends(first);
        assert_eq!(red_main(own, &ENTER), "RED_MAIN=mine");
        assert_eq!(red_main(own, &["give-up"]), "RED_MAIN_CLAIM=given-up");
        assert_eq!(red_main(own, &ENTER), "RED_MAIN=mine");
        let land = [
            "land",
            "--change",
            "5",
            "--may-merge",
            "--wait-seconds",
            "0",
        ];
        assert_eq!(red_main(own, &land), "RED_MAIN_LAND=unreviewed");
        let head = commit(77);
        branch.state(|own| own.change = Some(head.clone()));
        agree("a/shop", 5, &head);
        for _ in 0..2 {
            assert_eq!(red_main(own, &land), "RED_MAIN_LAND=merged");
        }
        assert_eq!(branch.open(), [true]);
        assert_eq!(red_main(own, &ENTER), "RED_MAIN=green");
        assert!(branch.state(|own| own.claim.is_none()));
        assert_eq!(branch.open(), [false]);
    }

    /// A run ended after its repair was merged, before anybody saw that the branch is
    /// green. The next run's first call closes the issue and the claim.
    #[test]
    fn the_next_run_ends_a_repair_whose_session_is_gone() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let app = names(kind).app;
            let whole = Whole::new(kind, &[("s1", app, "")], Plot::default());
            let branch = DefaultBranch::new(kind, true);
            answers(&branch);
            TEST_REAL_PROCESSES.set(true);
            session_of(parent_id());
            let entered = enter_for_epic(app, kind == ForgeKind::GitLab, None).expect("an answer");
            assert_eq!(entered.entry, Entry::Mine);
            ends(parent_id());
            branch.repaired();
            assert!(branch.state(|own| own.claim.is_some()));
            session_of(id());
            called_by(&whole, i32::try_from(id()).expect("a process"));
            *whole.halts.borrow_mut() = Box::new(|it| it.starts_with("action start "));
            assert_eq!(whole.goes()[0], "action start s1.1");
            assert!(branch.state(|own| own.claim.is_none()));
            assert_eq!(branch.open(), [false]);
        }
    }

    /// A session that gave its repair to the host, whose agent works on `id-red`.
    fn repairing(kind: ForgeKind, steps: &[(&str, &str, &str)]) -> (Whole, DefaultBranch, String) {
        let whole = Whole::new(kind, steps, Plot::default());
        let branch = DefaultBranch::new(kind, true);
        answers(&branch);
        called_by(&whole, FAKE_DAEMON_PID);
        let halts = |it: &str| {
            let halts = ["action start ", "action wait ", "action end "];
            halts.iter().any(|halt| it.starts_with(halt))
        };
        *whole.halts.borrow_mut() = Box::new(halts);
        assert_eq!(whole.goes()[0], "action start @red-main.1");
        (whole, branch, format!("red-main {}", names(kind).app))
    }

    const GIVEN: [&str; 4] = ["--started", "@red-main.1", "--agent", "id-red"];

    /// The session breaks off while its repair is under way. The next one waits for that
    /// agent, whatever the branch says, and starts no second.
    fn a_repair_outlives_its_session(kind: ForgeKind) {
        // A step may have the name by which a repair is described.
        let (mut whole, branch, described) = repairing(kind, &[("red-main", names(kind).app, "")]);
        whole.host.agent("id-red", &described, Says::Working);
        assert_eq!(whole.host.after(&GIVEN), "wait -");

        whole.takes_over();
        let waits = format!(
            "outstanding {} an agent of an earlier session may still repair it",
            described.replace(' ', ":")
        );
        for is_repaired in [false, true] {
            if is_repaired {
                branch.repaired();
            }
            let lines = whole.goes();
            assert_eq!(lines[0], "action wait -", "{lines:?}");
            assert!(lines.contains(&waits), "{lines:?}");
            assert!(!whole.host.run.dir.join("red-main").exists());
        }

        whole.host.agent("id-red", &described, Says::Ended);
        assert_eq!(whole.goes()[0], "action start red-main.1");
        assert_eq!((branch.owners(), branch.open()), (1, vec![false]));
    }

    /// The repair's agent of a session that broke off fell silent, so nobody can tell
    /// whether it has ended: no other starts, and the operator is asked.
    #[test]
    fn a_repair_that_may_have_ended_is_waited_for() {
        let kind = ForgeKind::GitHub;
        let (mut whole, _, described) = repairing(kind, &[("s1", names(kind).app, "")]);
        whole.host.agent("id-red", &described, Says::Quiet);
        whole.host.call(&GIVEN);
        whole.takes_over();
        let lines = whole.goes();
        assert_eq!(lines[0], "action wait -", "{lines:?}");
        assert_eq!(whole.host.run.waiting(), Ok(Vec::new()));
        assert!(!whole.host.run.dir.join("red-main").exists());
    }

    /// The silent agent of a broken session counts as ended after an hour. It can't act on
    /// the repair any more, and its successor has a branch of its own.
    fn a_repair_of_a_broken_session_is_made_anew(kind: ForgeKind) {
        let app = names(kind).app;
        let (mut whole, branch, described) = repairing(kind, &[("s1", app, "")]);
        whole.host.agent("id-red", &described, Says::Quiet);
        whole.host.call(&GIVEN);
        let first = named(&whole, 0);
        let generation = || {
            let text = branch.state(|own| own.claim.as_ref().expect("a claim").text.clone());
            Claim::parse(&text).expect("a record").generation
        };
        let before = generation();
        whole.takes_over();
        assert_eq!(whole.goes()[0], "action wait -");
        let silent = whole.host.looped.dir().join("silent.tsv");
        let since = || fs::read_to_string(&silent).expect("who is silent");
        let text = since();
        let (who, at) = text.trim_end().rsplit_once('\t').expect("a line");
        let past = at.parse::<i64>().expect("a time") - 3_601;
        let past = format!("{who}\t{past}\n");

        // The merge that it asked for decides first.
        let record = branch.state(|own| own.claim.as_ref().expect("a claim").text.clone());
        branch.state(|own| {
            let mut claim = Claim::parse(&record).expect("a record");
            let head = commit(900);
            claim.repair = Repair::Submitted {
                change: Change { number: 5, head },
            };
            own.stores(&claim.render().expect("a record"));
            (own.change, own.is_queued) = (Some(commit(900)), true);
        });
        fs::write(&silent, &past).expect("an hour");
        let lines = whole.goes();
        let why = "agent-id-red: the merge it asked for hasn't ended";
        assert!(lines.iter().any(|line| line.ends_with(why)), "{lines:?}");
        assert_eq!(generation(), before);
        assert_eq!(since(), past);
        branch.state(|own| own.is_queued = false);
        whole.goes();
        assert_ne!(generation(), before);
        let give_up = ["give-up"];
        assert_eq!(of_repair(app, &give_up, &first), "RED_MAIN_CLAIM=not-mine");
        assert_eq!(of_repair(app, &ENTER, &first), "RED_MAIN=claimed");
    }

    /// Two runs may each make their first repair in one second.
    #[test]
    fn no_two_repairs_have_one_name() {
        let of = |run: &str| {
            let start = (run, 1, "a session");
            repair_id(&Request::start(start, ("@red-main", 1, "-"), Cause::Red, 9))
        };
        assert_ne!(of("/runs/x-1"), of("/runs/x-2"));
        assert!(!of("/a run/x 1").contains([' ', '/']));
    }

    #[test]
    fn a_repair_of_a_broken_session_is_made_anew_on_github() {
        a_repair_of_a_broken_session_is_made_anew(ForgeKind::GitHub);
    }

    #[test]
    fn a_repair_of_a_broken_session_is_made_anew_on_gitlab() {
        a_repair_of_a_broken_session_is_made_anew(ForgeKind::GitLab);
    }

    /// The repair's agent of this session falls silent. After an hour a second one makes
    /// the repair anew, and whatever the first one still does changes nothing (#10695).
    fn a_silent_repair_is_made_anew(kind: ForgeKind) {
        let app = names(kind).app;
        let (whole, branch, described) = repairing(kind, &[("s1", app, "")]);
        whole.host.agent("id-red", &described, Says::Quiet);
        assert_eq!(whole.host.after(&GIVEN), "wait -");
        let dir = whole.host.run.dir.join("red-main");
        let agent = |at: usize| {
            let request = requests_of(&dir).expect("the repairs").remove(at);
            let prompt = request.launch.expect("its call").prompt;
            let (_, id) = prompt.split_once("--repair ").expect("its name");
            id.split(' ').next().expect("a word").to_owned()
        };
        let first = agent(0);
        let asked = |words: &[&str], repair: &str| {
            let named = ["--repo", app, "--repair", repair];
            let named = if repair.is_empty() {
                &named[..2]
            } else {
                &named
            };
            let line = [&["red-main"], words, named].concat();
            let text = told(&Line::try_parse_from(line).expect("a command").command);
            text.lines().next().expect("a line").to_owned()
        };
        let claim = || {
            let text = branch.state(|own| own.claim.as_ref().expect("a claim").text.clone());
            Claim::parse(&text).expect("a record")
        };
        let before = claim();
        assert_eq!(asked(&ENTER, &first), "RED_MAIN=mine");
        let at = |minutes: i64| {
            let pace = Pace::fake(Host::now() + minutes * 60);
            whole.host.call_at(&pace, &[]).expect("session").lines
        };
        assert_eq!(at(50)[0], "action wait -");
        // The merge that it asked for decides first. Until then it keeps the repair.
        branch.state(|own| {
            let mut claim = before.clone();
            let head = commit(900);
            claim.repair = Repair::Submitted {
                change: Change { number: 5, head },
            };
            own.stores(&claim.render().expect("a record"));
            (own.change, own.is_queued) = (Some(commit(900)), true);
        });
        assert_eq!(at(61)[0], "action wait -");
        assert_eq!(claim().generation, before.generation);
        assert!(having(&first).is_file());
        branch.state(|own| own.is_queued = false);
        let lines = at(62);
        assert_eq!(lines[0], "action start @red-main.2", "{lines:?}");
        let again = format!("{described} 2");
        assert!(lines.contains(&format!("description {again}")));

        // The claim and its issue stay, and the branch is another.
        let after = claim();
        assert_eq!(
            after.owner.map(|own| own.token),
            before.owner.as_ref().map(|own| own.token.clone())
        );
        assert_ne!(after.generation, before.generation);
        assert_eq!((branch.owners(), branch.open()), (1, vec![true]));
        let text = || branch.state(|own| own.claim.as_ref().map(|own| own.text.clone()));
        let stored = text();
        let land = ["land", "--change", "5", "--may-merge"];
        let second = agent(1);
        for (words, key, answer) in [
            (&ENTER[..], "RED_MAIN", "claimed"),
            (&["review", "--change", "5"], "RED_MAIN_REVIEW", "not-mine"),
            (&land, "RED_MAIN_LAND", "not-mine"),
            (&["give-up"], "RED_MAIN_CLAIM", "not-mine"),
        ] {
            // By its name, by none and by one that nobody has.
            for repair in [&first, "", "another"] {
                assert_eq!(asked(words, repair), format!("{key}={answer}"));
            }
            // Who has the repair can't be read: then nobody acts.
            let file = having(&second);
            fs::write(&file, [0xff]).expect("damaged");
            for repair in [&first, &second] {
                assert_eq!(asked(words, repair), format!("{key}=unknown"));
            }
            fs::write(&file, &second).expect("whole again");
        }
        assert_eq!(text(), stored);
        assert_eq!(asked(&ENTER, &second), "RED_MAIN=mine");

        // The first one wakes up, and holds nothing.
        whole.host.agent("id-red", &described, Says::Working);
        whole.host.agent("id-2", &again, Says::Working);
        let words = ["--started", "@red-main.2", "--agent", "id-2"];
        assert_eq!(whole.host.after(&words), "wait -");
        whole.waits.set(whole.waits.get() + 4);
        branch.repaired();
        whole.host.agent("id-2", &again, Says::Ended);
        *whole.halts.borrow_mut() = Box::new(|_| false);
        let lines = whole.goes();
        assert_eq!(lines[0], "action end phase-done", "{lines:?}");
        whole.finishes();
        assert_eq!((branch.owners(), branch.open()), (1, vec![false]));
    }

    /// The second repair falls silent too: the pause leaves the claim to others.
    #[test]
    fn a_pause_after_a_silent_repair_holds_no_claim() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let (whole, branch, described) = repairing(kind, &[("s1", names(kind).app, "")]);
            whole.host.agent("id-red", &described, Says::Quiet);
            assert_eq!(whole.host.after(&GIVEN), "wait -");
            let at = |minutes: i64, words: &[&str]| {
                let pace = Pace::fake(Host::now() + minutes * 60);
                whole.host.call_at(&pace, words).expect("session").lines
            };
            assert_eq!(at(62, &[])[0], "action start @red-main.2");
            whole
                .host
                .agent("id-2", &format!("{described} 2"), Says::Quiet);
            let words = ["--started", "@red-main.2", "--agent", "id-2"];
            assert_eq!(at(62, &words)[0], "action wait -");
            assert!(branch.is_claimed());
            let lines = at(190, &[]);
            assert!(!lines[0].contains("@red-main"), "{lines:?}");
            assert!(!branch.is_claimed(), "{lines:?}");
        }
    }

    /// The name of the repairing agent of the request at `at`, as its call gives it.
    fn named(whole: &Whole, at: usize) -> String {
        let requests = requests_of(&red_dir(&whole.host.run)).expect("the repairs");
        let prompt = &requests[at].launch.as_ref().expect("its call").prompt;
        let (_, id) = prompt.split_once("--repair ").expect("its name");
        id.split(' ').next().expect("a word").to_owned()
    }

    /// The first line that `red-main` prints for `words` of the repair `repair` of `app`.
    fn of_repair(app: &str, words: &[&str], repair: &str) -> String {
        let line = [&["red-main"], words, &["--repo", app, "--repair", repair]].concat();
        let text = told(&Line::try_parse_from(line).expect("a command").command);
        text.lines().next().expect("a line").to_owned()
    }

    const LAND: [&str; 6] = [
        "land",
        "--change",
        "5",
        "--may-merge",
        "--wait-seconds",
        "0",
    ];

    /// A repair's agent ends with a pull request that a person has to approve. That is
    /// asked once, no second agent takes it up, and the project's steps go on, though the
    /// branch was red at the start. Once it is approved, an agent lands it.
    fn a_repair_waits_for_an_approval(kind: ForgeKind) {
        let app = names(kind).app;
        let (whole, branch, described) = repairing(kind, &[("s1", app, "")]);
        whole.host.agent("id-red", &described, Says::Working);
        assert_eq!(whole.host.after(&GIVEN), "wait -");
        let first = named(&whole, 0);
        let head = commit(900);
        branch.state(|own| (own.change, own.owed) = (Some(head.clone()), 1));
        agree(app, 5, &head);
        assert_eq!(of_repair(app, &LAND, &first), "RED_MAIN_LAND=ready");
        whole.host.agent("id-red", &described, Says::Ended);

        let asked = || {
            let rows = whole.host.run.waiting().expect("the rows").into_iter();
            let rows = rows.map(|row| (row.kind.to_string(), row.reference, row.holds));
            rows.collect::<Vec<_>>()
        };
        let separator = if kind == ForgeKind::GitLab { '!' } else { '#' };
        let row = ("approval".to_owned(), format!("{app}{separator}5"), vec![]);
        assert_eq!(whole.host.next(), "start s1.1");
        assert_eq!(asked(), std::slice::from_ref(&row));
        assert_eq!(whole.host.started("s1.1", "id-s1", "s1 own"), "wait -");
        assert_eq!(whole.host.next(), "wait -");
        assert_eq!(asked(), std::slice::from_ref(&row));
        assert_eq!(
            requests_of(&red_dir(&whole.host.run)).expect("them").len(),
            1
        );
        // The hand-back asks for it only as long as it is owed.
        let told = || {
            let lines = deciding_alone::told(&whole.host.run).expect("the lines");
            let of = format!("waits for a person {}: ", row.1);
            lines.iter().filter(|line| line.starts_with(&of)).count()
        };
        assert_eq!(told(), 1);

        branch.state(|own| own.owed = 0);
        let lines = whole.host.call(&[]);
        let mut rows = whole.host.run.waiting().expect("the rows");
        rows.retain(|own| own.reference != row.1);
        whole.host.run.save_waiting(&rows).expect("settled");
        assert_eq!(told(), 0);
        let begins = |it: &String| it.starts_with("action start @red-main.2");
        assert!(lines.iter().any(begins), "{lines:?}");
    }

    #[test]
    fn a_repair_waits_for_an_approval_on_github() {
        a_repair_waits_for_an_approval(ForgeKind::GitHub);
    }

    #[test]
    fn a_repair_waits_for_an_approval_on_gitlab() {
        a_repair_waits_for_an_approval(ForgeKind::GitLab);
    }

    /// A change that owes an approval and can't be merged as it is needs an agent first.
    #[test]
    fn a_repair_in_conflict_waits_for_no_approval() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let app = names(kind).app;
            let (whole, branch, described) = repairing(kind, &[("s1", app, "")]);
            whole.host.agent("id-red", &described, Says::Working);
            assert_eq!(whole.host.after(&GIVEN), "wait -");
            let head = commit(900);
            branch.state(|own| (own.change, own.owed) = (Some(head.clone()), 1));
            agree(app, 5, &head);
            let ready = of_repair(app, &LAND, &named(&whole, 0));
            assert_eq!(ready, "RED_MAIN_LAND=ready");
            let conflict = Obstacle::Conflict("a conflict".to_owned());
            branch.state(|own| own.obstacle = Some(conflict));
            whole.host.agent("id-red", &described, Says::Ended);
            assert_eq!(whole.host.next(), "start @red-main.2");
            assert_eq!(whole.host.run.waiting(), Ok(Vec::new()));
        }
    }

    /// Two repairs failed: the next one begins after a pause, and the steps of the project
    /// wait no longer, nor does the only slot stay empty for them.
    #[test]
    fn steps_go_on_while_the_next_repair_pauses() {
        set_test_var("LARCH_IMPLEMENT_EPIC_AGENTS", "1");
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let (whole, _, described) = repairing(kind, &[("s1", names(kind).app, "")]);
            whole.host.agent("id-red", &described, Says::Ended);
            assert_eq!(whole.host.after(&GIVEN), "start @red-main.2");
            whole
                .host
                .agent("id-2", &format!("{described} 2"), Says::Ended);
            let words = ["--started", "@red-main.2", "--agent", "id-2"];
            assert_eq!(whole.host.after(&words), "start s1.1");
        }
    }

    /// The host never shows a repair's agent that it said it had started. After an hour
    /// another one makes the repair.
    #[test]
    fn a_repair_that_the_host_does_not_show_is_made_anew() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let (whole, ..) = repairing(kind, &[("s1", names(kind).app, "")]);
            assert_eq!(whole.host.after(&GIVEN), "wait -");
            let at = |minutes: i64| {
                let pace = Pace::fake(Host::now() + minutes * 60);
                whole.host.call_at(&pace, &[]).expect("session").lines
            };
            assert_eq!(at(50)[0], "action wait -");
            let lines = at(62);
            assert_eq!(lines[0], "action start @red-main.2", "{lines:?}");
        }
    }

    /// An agent gives its repair up. The next one begins after a pause, the project's steps
    /// wait no longer, and why it did so stays on this machine.
    fn a_given_up_repair_pauses(kind: ForgeKind, by_person: bool) {
        let app = names(kind).app;
        let (whole, branch, described) = repairing(kind, &[("s1", app, "")]);
        whole.host.agent("id-red", &described, Says::Working);
        assert_eq!(whole.host.after(&GIVEN), "wait -");
        let why = "alert 7 is a false alarm";
        let give_up = ["give-up", "--why", why];
        let first = named(&whole, 0);
        // The reason is there before the claim is free, so that a stop loses nothing.
        let file = whole.host.looped.dir().join("red-main-gave-up");
        let is_kept = Arc::new(Mutex::new(false));
        let seen = (file.clone(), Arc::clone(&is_kept));
        branch.state(|own| {
            own.meanwhile = Some(Box::new(move || {
                *seen.1.lock().expect("a lock") = seen.0.exists();
            }));
        });
        assert_eq!(of_repair(app, &give_up, &first), "RED_MAIN_CLAIM=given-up");
        assert!(*is_kept.lock().expect("a lock"));
        // A try that was cut off is made again, and leaves one line.
        note_given_up(&whole.host.run.dir, &first, why).expect("again");
        let text = fs::read_to_string(&file).expect("why");
        assert_eq!(text.lines().count(), 1, "{text}");
        whole.host.agent("id-red", &described, Says::Ended);

        let lines = whole.host.call(&[]);
        assert_eq!(lines[0], "action start s1.1", "{lines:?}");
        assert_eq!(whole.host.started("s1.1", "id-s1", "s1 own"), "wait -");
        let lines = whole.host.call(&[]);
        let pauses = |it: &String| it.contains("its agent gave it up");
        assert!(lines.iter().any(pauses), "{lines:?}");
        // Meanwhile any other session may repair it.
        assert!(!branch.is_claimed());
        assert!(!lines.iter().any(|it| it.contains(why)), "{lines:?}");
        let kept = whole.host.looped.dir().join("red-main-gave-up");
        assert!(fs::read_to_string(&kept).expect("why").contains(why));
        let mode = fs::metadata(&kept).expect("the file").permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        assert_eq!(whole.host.run.waiting(), Ok(Vec::new()));
        // A person ends the try, though the branch is red. The session doesn't forget it.
        if by_person {
            branch.state(|own| own.issues[0].open = false);
            let lines = whole.host.call(&[]);
            let waits = |it: &String| it.contains("begins with the next look");
            assert!(lines.iter().any(waits), "{lines:?}");
        }
        let later = if by_person { 0 } else { 7_200 };
        let later = Pace::fake(Host::now() + later);
        let lines = whole.host.call_at(&later, &[]).expect("session").lines;
        let again = |it: &String| it.starts_with("action start @red-main.2");
        assert!(lines.iter().any(again), "{lines:?}");
    }

    #[test]
    fn a_given_up_repair_pauses_on_github() {
        a_given_up_repair_pauses(ForgeKind::GitHub, false);
        a_given_up_repair_pauses(ForgeKind::GitHub, true);
    }

    #[test]
    fn a_given_up_repair_pauses_on_gitlab() {
        a_given_up_repair_pauses(ForgeKind::GitLab, false);
        a_given_up_repair_pauses(ForgeKind::GitLab, true);
    }

    /// A project was red at the start, and its repair outlives the session. The next one
    /// still holds the project's steps for it, and no other project's.
    #[test]
    fn a_surviving_repair_holds_its_own_project_alone() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let (app, lib) = (names(kind).app, names(kind).lib);
            let (mut whole, _, described) = repairing(kind, &[("s1", app, ""), ("s2", lib, "")]);
            let first = whole.host.run.session().1;
            fs::write(whole.host.looped.dir().join("by-person"), first).expect("the mark");
            whole.host.agent("id-red", &described, Says::Working);
            assert_eq!(whole.host.after(&GIVEN), "start s2.1");
            whole.host.agent("id-s2", "s2 own", Says::Ended);
            whole.host.started("s2.1", "id-s2", "s2 own");
            whole.host.agent("id-s2", "s2 own", Says::Ended);
            whole.takes_over();
            *whole.halts.borrow_mut() = Box::new(|it| it.contains(" s2."));
            assert_eq!(whole.goes()[0], "action wake s2.2");
            whole.host.agent("id-s2", "s2 own", Says::Working);
            let next = whole.host.after(&["--started", "s2.2", "--agent", "id-s2"]);
            assert_eq!(next, "wait -");
            let lines = whole.host.call(&[]);
            let waits = |it: &String| it.starts_with(&format!("outstanding red-main:{app} "));
            assert!(lines.iter().any(waits), "{lines:?}");
            let (steps, held) = recovering::held(&whole.host.run).expect("the holds");
            assert!(steps.is_empty(), "{steps:?}");
            assert!(held[0].starts_with("recovering - session 1 "), "{held:?}");
        }
    }

    /// An agreement is for the agent that had the review made, and nobody else.
    #[test]
    fn an_agreement_is_for_one_agent_alone() {
        let kind = ForgeKind::GitHub;
        let app = names(kind).app;
        let (whole, branch, _) = repairing(kind, &[("s1", app, "")]);
        let first = named(&whole, 0);
        let head = commit(900);
        branch.state(|own| own.change = Some(head.clone()));
        agree(app, 5, &head);
        give_to_agent(app, false, "another", &whole.host.run.dir).expect("given");
        assert_eq!(of_repair(app, &LAND, "another"), "RED_MAIN_LAND=unreviewed");
        give_to_agent(app, false, &first, &whole.host.run.dir).expect("given");
        assert_eq!(of_repair(app, &LAND, &first), "RED_MAIN_LAND=merged");
    }

    /// The operator cancels while the repair's pull request waits in the merge queue, or
    /// before it was sent: it merges no more.
    #[test]
    fn a_cancelled_run_merges_no_repair() {
        for (kind, is_queued) in [
            (ForgeKind::GitHub, true),
            (ForgeKind::GitHub, false),
            (ForgeKind::GitLab, true),
            (ForgeKind::GitLab, false),
        ] {
            let app = names(kind).app;
            let (whole, branch, _) = repairing(kind, &[("s1", app, "")]);
            let first = named(&whole, 0);
            let head = commit(900);
            branch.state(|own| own.change = Some(head.clone()));
            agree(app, 5, &head);
            if is_queued {
                branch.state(|own| {
                    let stored = own.claim.as_ref().expect("a claim");
                    let mut claim = Claim::parse(&stored.text).expect("a record");
                    let change = Change { number: 5, head };
                    claim.repair = Repair::Submitted { change };
                    own.stores(&claim.render().expect("a record"));
                    own.is_queued = true;
                });
                assert_eq!(of_repair(app, &LAND, &first), "RED_MAIN_LAND=waiting");
            }
            whole.host.looped.end_as(true).expect("loop-end");
            // No agent has to come back for that.
            assert!(!branch.state(|own| own.is_queued));
            let before = branch.state(|own| own.newest);
            assert_eq!(of_repair(app, &LAND, &first), "RED_MAIN_LAND=ready");
            assert_eq!(branch.state(|own| own.newest), before);
        }
    }

    /// Its agent gave the repair up while the queue had it, or another session took it for
    /// left: the record doesn't say `Submitted`, or nobody has the claim.
    #[test]
    fn a_cancellation_finds_a_repair_that_its_agent_left_in_the_queue() {
        for (is_given_up, is_waiting, number, leaves, is_told) in [
            (true, false, 5, true, false),
            // A person may have queued what was ready.
            (true, true, 5, false, true),
            (false, true, 5, false, true),
            // Somebody else's.
            (true, true, 6, false, false),
        ] {
            let kind = ForgeKind::GitHub;
            let app = names(kind).app;
            let (whole, branch, _) = repairing(kind, &[("s1", app, "")]);
            let head = commit(900);
            branch.state(|own| own.change = Some(head.clone()));
            agree(app, 5, &head);
            branch.state(|own| {
                let stored = own.claim.as_ref().expect("a claim");
                let mut claim = Claim::parse(&stored.text).expect("a record");
                let change = Change { number, head };
                claim.repair = if is_waiting {
                    let taken = false;
                    Repair::Waiting { change, taken }
                } else {
                    Repair::Submitted { change }
                };
                if is_given_up {
                    claim.owner = None;
                }
                own.stores(&claim.render().expect("a record"));
                own.is_queued = true;
            });
            let lines = whole.host.looped.end_as(true).expect("loop-end");
            assert_eq!(branch.state(|own| own.is_queued), !leaves);
            let tells = |it: &String| {
                it.starts_with("still\tthe merge queue") && it.contains("pull request 5")
            };
            assert_eq!(lines.iter().any(tells), is_told, "{lines:?}");
        }
    }

    /// The file that says that the agent `repair` has the repair.
    fn having(repair: &str) -> PathBuf {
        let all = larch_state_dir().expect("a state").join("red-main");
        let entries = |dir: &Path| {
            let entries = fs::read_dir(dir).into_iter().flatten().flatten();
            entries.map(|entry| entry.path()).collect::<Vec<_>>()
        };
        let sessions = entries(&all).into_iter().flat_map(|dir| entries(&dir));
        let mut files = sessions.map(|dir| dir.join("agent"));
        let own = |file: &PathBuf| fs::read_to_string(file).is_ok_and(|text| text == repair);
        files.find(own).expect("its file")
    }

    /// The silent agent is of an earlier run of the same session (#10695).
    #[test]
    fn a_silent_repair_of_the_sessions_run_before_is_made_anew() {
        let kind = ForgeKind::GitHub;
        let (mut whole, _, described) = repairing(kind, &[("s1", names(kind).app, "")]);
        whole.host.agent("id-red", &described, Says::Quiet);
        assert_eq!(whole.host.after(&GIVEN), "wait -");
        let before = red_dir(&whole.host.run);
        let (n, id) = whole.host.run.session();
        let again = Host::loaded(&whole.host.looped, (n, &id), 3, None);
        whole.in_session(again);
        assert_ne!(red_dir(&whole.host.run), before);
        assert_eq!(whole.goes()[0], "action wait -");
        let pace = Pace::fake(Host::now() + 61 * 60);
        let lines = whole.host.call_at(&pace, &[]).expect("session").lines;
        assert_eq!(lines[0], "action start @red-main.1", "{lines:?}");
        let again = format!("description {described} 2");
        assert!(lines.contains(&again), "{lines:?}");
        let first = requests_of(&before).expect("the repairs").remove(0);
        assert!(!first.is_open());
    }

    #[test]
    fn a_silent_repair_is_made_anew_on_github() {
        a_silent_repair_is_made_anew(ForgeKind::GitHub);
    }

    #[test]
    fn a_silent_repair_is_made_anew_on_gitlab() {
        a_silent_repair_is_made_anew(ForgeKind::GitLab);
    }

    /// A session whose repair works on `id-red` in the state of the issue (#10666): all
    /// steps are finished and the epic's review is due when it first sees the red branch.
    fn repairing_last(kind: ForgeKind) -> (Whole, DefaultBranch, String) {
        let app = names(kind).app;
        let mut whole = Whole::new(kind, &[("s1", app, "")], Plot::default());
        let branch = DefaultBranch::new(kind, false);
        answers(&branch);
        TEST_REAL_PROCESSES.set(true);
        called_by(&whole, i32::try_from(id()).expect("a process"));
        *whole.halts.borrow_mut() = Box::new(|it| it.contains("epic-snapshot-"));
        whole.goes();
        let table = whole.host.run.table().expect("the steps");
        assert!(table.steps.iter().all(|step| step.state.is_finished()));
        branch.merges(true);
        whole.takes_over();

        *whole.halts.borrow_mut() = Box::new(|it| it.starts_with("action start @red-main."));
        assert_eq!(whole.goes()[0], "action start @red-main.1");
        let described = format!("red-main {app}");
        whole.host.agent("id-red", &described, Says::Working);
        assert_eq!(whole.host.after(&GIVEN), "wait -");
        whole.waits.set(whole.waits.get() + 1);
        (whole, branch, described)
    }

    fn a_red_branch_is_repaired_beside_the_last_review(kind: ForgeKind) {
        let (whole, branch, described) = repairing_last(kind);
        branch.repaired();
        whole.host.agent("id-red", &described, Says::Ended);
        assert_eq!(whole.goes()[0], "action end phase-done");
        let ended = requests_of(&red_dir(&whole.host.run)).expect("the requests");
        let ended = ended
            .iter()
            .map(|own| own.ended.as_ref().map(|end| end.how));
        assert_eq!(ended.collect::<Vec<_>>(), [Some(How::Result)]);
        whole.finishes();
        assert_eq!((branch.owners(), branch.open()), (1, vec![false]));
    }

    #[test]
    fn a_red_branch_is_repaired_beside_the_last_review_on_github() {
        a_red_branch_is_repaired_beside_the_last_review(ForgeKind::GitHub);
    }

    #[test]
    fn a_red_branch_is_repaired_beside_the_last_review_on_gitlab() {
        a_red_branch_is_repaired_beside_the_last_review(ForgeKind::GitLab);
    }

    /// The branch is green again and the epic's review is done, but the repair's agent of
    /// a session that broke off still works: the next one doesn't end before it.
    #[test]
    fn a_session_ends_after_the_repair_of_an_earlier_one() {
        let (mut whole, branch, described) = repairing_last(ForgeKind::GitHub);
        whole.takes_over();
        branch.repaired();
        *whole.halts.borrow_mut() =
            Box::new(|it| it == "action wait -" || it.starts_with("action end "));
        let why = "an agent of an earlier session may still repair it";
        let waits = format!("outstanding {} {why}", described.replace(' ', ":"));
        let mut lines = whole.host.call(&[]);
        let is_hold = |it: &&String| it.starts_with("outstanding ");
        loop {
            lines = whole.goes_on(lines);
            assert_eq!(lines[0], "action wait -", "{lines:?}");
            let holds: Vec<_> = lines.iter().filter(is_hold).collect();
            assert!(holds.contains(&&waits), "{lines:?}");
            if holds.len() == 1 && whole.host.live_jobs().is_empty() {
                break;
            }
            whole.runs_jobs();
            lines = whole.host.call(&[]);
        }
        assert_eq!(branch.open(), [false]);
        whole.host.agent("id-red", &described, Says::Ended);
        assert_eq!(whole.goes()[0], "action end phase-done");
    }

    #[test]
    fn a_repair_outlives_its_session_on_github() {
        a_repair_outlives_its_session(ForgeKind::GitHub);
    }

    #[test]
    fn a_repair_outlives_its_session_on_gitlab() {
        a_repair_outlives_its_session(ForgeKind::GitLab);
    }

    /// One session repairs a failure after another, each proven green (#10634). One
    /// whose repairs fail is given up, and the next, after a green branch, is
    /// repaired again.
    fn every_failure_has_its_own_tries(kind: ForgeKind) {
        let app = names(kind).app;
        let whole = Whole::new(kind, &[("s1", app, "")], Plot::default());
        let branch = DefaultBranch::new(kind, true);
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
        // The step waited for the repair, and goes on while the next one pauses.
        assert_eq!(lines[0], "action start s1.1", "{lines:?}");
        assert_eq!(whole.host.started("s1.1", "id-s1", "s1 own"), "wait -");
        let lines = whole.host.call(&[]);
        let pauses = |it: &String| it.contains("red after 2 repairs");
        assert!(lines.iter().any(pauses), "{lines:?}");
        assert!(!branch.is_claimed());
        let token = branch.state(|own| own.owners.first().cloned());
        let token = token.expect("an owner");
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
        // A person repairs it, which ends the tries. Nobody had the repair, so no agent
        // has to prove it, and its issue stays open.
        branch.merges(false);
        let lines = whole.host.call(&[]);
        assert!(!lines.iter().any(pauses), "{lines:?}");
        assert!(!branch.is_claimed());
        assert_eq!(branch.open(), [false, false, false, true]);
        // The next failure doesn't wait for the pause.
        branch.merges(true);
        let agent = repair(6);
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
        let branch = DefaultBranch::new(kind, false);
        answers(&branch);
        TEST_REAL_PROCESSES.set(true);
        called_by(&whole, i32::try_from(id()).expect("a process"));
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
        let branch = DefaultBranch::new(ForgeKind::GitHub, false);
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
        branch.state(|own| {
            own.meanwhile = Some(Box::new(move || {
                fs::write(&ledger, &taken).expect("the ledger");
            }));
        });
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
            let branch = DefaultBranch::new(kind, true);
            for (pid, starts) in [
                (FAKE_DAEMON_PID, "action start @red-main.1"),
                (FAKE_CHILD_PID, "action start s1.1"),
            ] {
                let whole = Whole::new(kind, &[("s1", app, "")], Plot::default());
                answers(&branch);
                called_by(&whole, pid);
                let looks = branch.state(|own| own.looks);
                *whole.halts.borrow_mut() = Box::new(|it| it.starts_with("action start "));
                assert_eq!(whole.goes()[0], starts);
                assert!(branch.state(|own| own.looks) > looks, "it asked nothing");
            }
            assert_eq!((branch.owners(), branch.open()), (1, vec![true]));
        }
    }
}
