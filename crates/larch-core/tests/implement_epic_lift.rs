//! The GitLab approval lift (#9198), on the fake GitLab forge.
#![expect(
    clippy::significant_drop_tightening,
    reason = "each setup holds the fake's state for its whole edit"
)]

use larch_core::implement_epic::{
    holder,
    approvals::{GitLabBranch, ProjectRule, RuleKind},
    forge::{
        AccessTier, ApprovalSetting, Authorization, AutoMerge, ChangeState, Failure, FailureKind,
        ForgeKind, LiftKind, LiftMerge, LiftReport, LiftRequest, MergeMethod, MergeResult,
        Mergeability, Recovery, RunForge, StillAuthorized,
    },
    lift::{
        LiftPlace, LiftSettings, LiftState, RecordedSetting, ReportLine, RestoreWord,
        binding::{LiftRun, recover, restore_state},
        disk,
        left::{AUTO_MERGE_TITLE, SETTING_TITLE, end_left_lifted},
        state_path,
    },
};
use larch_test_support::{
    CallHook, FakeApprovalBranch, FakeLiftClock, FakeLiftEnv, FakeLiftProject, FakeRunForge,
};
use std::{
    future::Future,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    task::{Context, Poll, Waker},
};

const PR: &str = "g/p!12";
const PID: u32 = 4242;

fn head() -> String {
    "a".repeat(40)
}

fn block_on<F: Future>(future: F) -> F::Output {
    let mut context = Context::from_waker(Waker::noop());
    let mut future = std::pin::pin!(future);
    match future.as_mut().poll(&mut context) {
        Poll::Ready(value) => value,
        Poll::Pending => panic!("test future unexpectedly yielded"),
    }
}

fn holds(line: &str) -> bool {
    holder::pid(line).is_some_and(|pid| pid == PID)
}

const fn nobody_holds(_: &str) -> bool {
    false
}

struct World {
    forge: Arc<FakeRunForge>,
    _dir: tempfile::TempDir,
    settings: LiftSettings,
    /// The PRs of the landing's step.
    own: Vec<String>,
    clock: Arc<AtomicU64>,
    term: Arc<AtomicBool>,
}

fn setting(name: &str, value: &str, branches: &[&str]) -> ApprovalSetting {
    ApprovalSetting {
        name: name.to_owned(),
        value: value.to_owned(),
        lifted: "0".to_owned(),
        rest: "users=alice".to_owned(),
        branches: branches.iter().map(|&branch| branch.to_owned()).collect(),
        mr_rule: false,
        satisfied: false,
    }
}

fn other_mr(iid: u64, target: &str) -> AutoMerge {
    AutoMerge {
        iid,
        state: ChangeState::Open,
        target: target.to_owned(),
        head: format!("{iid:040}"),
        set: true,
        merge_user: "bob".to_owned(),
        strategy: "merge_when_pipeline_succeeds".to_owned(),
        squash: true,
        should_remove_source_branch: true,
        force_remove_source_branch: false,
    }
}

fn world() -> World {
    let forge = FakeRunForge::new(ForgeKind::GitLab);
    forge.add_change(PR, "feature", &head());
    let clock = Arc::new(AtomicU64::new(1_800_000_000));
    let term = Arc::new(AtomicBool::new(false));
    {
        let mut state = forge.state();
        state
            .tiers
            .entry("g/p".to_owned())
            .or_default()
            .insert("run-bot".to_owned(), AccessTier::Maintain);
        state.approval_branches.insert(
            "g/p:main".to_owned(),
            FakeApprovalBranch::GitLab(GitLabBranch {
                branch: "main".to_owned(),
                keep: None,
                access: None,
                protected: Some(true),
                rules: Some(vec![ProjectRule {
                    name: "Security".to_owned(),
                    kind: RuleKind::Regular,
                    required: 2,
                    branches: vec!["main".to_owned()],
                    all_protected: false,
                    hidden_groups: false,
                }]),
                protections: Some(Vec::new()),
                codeowners: Some(false),
                approvals_before_merge: Some(0),
                merge_trains: Some(false),
            }),
        );
        state.owed.insert(PR.to_owned(), true);
        state.lift_env = FakeLiftEnv {
            pid: PID,
            holds,
            clock: Arc::clone(&clock),
            signalled: Arc::clone(&term),
            waits: false,
        };
        state.lift_projects.insert(
            "g/p".to_owned(),
            FakeLiftProject {
                host: "gitlab.example.com".to_owned(),
                id: 42,
                settings: vec![setting("rule Security", "2", &["main"])],
                ..FakeLiftProject::default()
            },
        );
    }
    let dir = tempfile::tempdir().expect("state dir");
    World {
        forge: Arc::new(forge),
        settings: LiftSettings {
            state_dir: dir.path().to_path_buf(),
            lifts: 3,
            lift_seconds: 30,
        },
        _dir: dir,
        own: vec![PR.to_owned()],
        clock,
        term,
    }
}

impl World {
    fn project(&self, edit: impl FnOnce(&mut FakeLiftProject)) {
        edit(self.forge.state().lift_projects.get_mut("g/p").expect("project"));
    }

    fn add_other(&self, iid: u64, target: &str) {
        let reference = format!("g/p!{iid}");
        self.forge
            .add_change(&reference, &format!("b{iid}"), &format!("{iid:040}"));
        let mut state = self.forge.state();
        target.clone_into(&mut state.changes.get_mut(&reference).expect("other").base);
        state
            .lift_projects
            .get_mut("g/p")
            .expect("project")
            .auto_merge
            .insert(iid, other_mr(iid, target));
    }

    /// Lift PR 12 through the fake GitLab's `merge_lifting_approval`, its
    /// lift running as [`PID`] with `holds` saying which locks are held.
    fn lift_with(
        &self,
        authorization: &Authorization,
        still: &Result<(), String>,
        holds: fn(&str) -> bool,
    ) -> LiftReport {
        self.forge.state().lift_env.holds = holds;
        self.lift_asking(authorization, MergeMethod::Merge, &|| still.clone())
    }

    /// Lift PR 12 by `method`.
    fn lift_asking(
        &self,
        authorization: &Authorization,
        method: MergeMethod,
        still: &(dyn Fn() -> Result<(), String> + Sync),
    ) -> LiftReport {
        let still: &StillAuthorized<'_> = &|| Box::pin(std::future::ready(still()));
        let merge = LiftMerge {
            method,
            squash: None,
        };
        let head = head();
        block_on(self.forge.merge_lifting_approval(LiftRequest {
            change: PR,
            own: &self.own,
            head: &head,
            authorization,
            still_authorized: still,
            may_send: &|| Ok(()),
            merge: &merge,
            settings: &self.settings,
        }))
        .expect("lift")
    }

    fn lift(&self) -> LiftReport {
        self.lift_with(&answer(), &Ok(()), holds)
    }

    /// `approvals restore` of one state file, as `pid` with `holds`.
    fn restore_as(
        &self,
        path: &std::path::Path,
        pid: u32,
        holds: &(dyn Fn(&str) -> bool + Sync),
    ) -> (RestoreWord, Vec<ReportLine>) {
        let restored = self
            .run_as(pid, holds, |run| block_on(restore_state(run, path)))
            .expect("restore");
        (restored.word, restored.lines)
    }

    fn run_as<T>(
        &self,
        pid: u32,
        holds: &(dyn Fn(&str) -> bool + Sync),
        act: impl FnOnce(&LiftRun<'_>) -> T,
    ) -> T {
        let clock = FakeLiftClock(Arc::clone(&self.clock));
        act(&LiftRun {
            forge: &*self.forge,
            lift: &*self.forge,
            settings: &self.settings,
            pid,
            start: None,
            holds,
            clock: &clock,
            signalled: &|| false,
        })
    }

    /// A later landing's recovery of the project, the lifting process gone.
    fn recover(&self) -> Recovery {
        self.run_as(PID + 1, &nobody_holds, |run| block_on(recover(run, PR)))
    }

    /// Lift with the restore's write refused: the state file left behind.
    fn left_lifted(&self) -> PathBuf {
        self.forge.state().pass_first.insert("write_approval".to_owned(), 1);
        self.forge.state().fail_times.insert("write_approval".to_owned(), 1);
        assert!(self.lift().left_lifted);
        self.unrestored().remove(0)
    }

    /// Run `act` just before the next call of `operation`.
    fn before(&self, operation: &str, act: impl FnOnce() + Send + 'static) {
        self.forge
            .state()
            .before
            .insert(operation.to_owned(), CallHook(Box::new(act)));
    }

    fn restore(&self, path: &std::path::Path) -> (RestoreWord, Vec<ReportLine>) {
        self.restore_as(path, PID, &holds)
    }

    /// The same once the lifting process is gone.
    fn restore_later(&self, path: &std::path::Path) -> (RestoreWord, Vec<ReportLine>) {
        self.restore_as(path, PID + 1, &nobody_holds)
    }

    fn value(&self, name: &str) -> String {
        let state = self.forge.state();
        let project = &state.lift_projects["g/p"];
        project
            .settings
            .iter()
            .chain(project.mr_rules.get(PR).into_iter().flatten())
            .find(|setting| setting.name == name)
            .map_or_else(String::new, |setting| setting.value.clone())
    }

    fn calls(&self) -> Vec<String> {
        self.forge.state().calls.clone()
    }

    fn notes(&self, change: &str) -> Vec<String> {
        self.forge.state().changes[change]
            .comments
            .iter()
            .map(|comment| comment.body.clone())
            .collect()
    }

    fn merged(&self) -> bool {
        self.forge.state().changes[PR].state == ChangeState::Merged
    }

    fn files(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(&self.settings.state_dir)
            .expect("dir")
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    fn lock(&self) -> PathBuf {
        LiftPlace {
            host: "gitlab.example.com".to_owned(),
            project_id: 42,
        }
        .lock(&self.settings.state_dir)
    }

    fn unrestored(&self) -> Vec<PathBuf> {
        disk::unrestored(&self.settings.state_dir, None).expect("listed")
    }
}

fn answer() -> Authorization {
    Authorization {
        kind: LiftKind::Answer,
        reference: "q3".to_owned(),
        words: String::new(),
    }
}

fn lines(report: &LiftReport) -> Vec<String> {
    report.lines.clone()
}

/// Whether the landing's merge was sent and merged.
const fn merged(report: &LiftReport) -> bool {
    matches!(report.result, MergeResult::Merged { .. })
}

/// Whether the lift stopped before the merge, its answer the `lifted none`
/// reason.
const fn not_sent(report: &LiftReport) -> bool {
    matches!(report.result, MergeResult::ReviewRequired(_))
}

#[test]
fn lift_merge_restore() {
    let world = world();
    let report = world.lift();
    assert!(merged(&report), "{report:?}");
    assert!(!report.left_lifted);
    assert!(world.merged());
    assert_eq!(world.value("rule Security"), "2");
    assert!(!world.lock().exists());
    assert_eq!(world.unrestored().len(), 0);
    assert_eq!(lines(&report), ["restored\trule Security\t0"]);
    let notes = world.notes(PR);
    assert_eq!(notes.len(), 2, "{notes:?}");
    assert!(notes[0].starts_with(&format!(
        "<!-- larch:approval-lift answer q3 !12 {} -->\n",
        head()
    )));
    assert!(notes[0].contains("authorized by the operator's answer \"lift\" to q3."));
    assert!(notes[0].contains("`rule Security` is lifted to `0`"));
    assert!(notes[1].contains("lifted for 0 seconds"));
    // The cached status was computed again by a title save before the merge.
    let calls = world.calls();
    let save = calls.iter().position(|call| call == "save title !12");
    let merge = calls.iter().position(|call| call.starts_with("merge g/p!12"));
    assert!(save < merge, "{calls:?}");
}

/// A note after the lift tells what was done, and holds up nothing of it.
#[test]
fn a_note_that_fails_after_the_lift_stops_no_restore() {
    let world = world();
    let mut state = world.forge.state();
    state.pass_first.insert("post_comment".to_owned(), 1);
    state.fail_times.insert("post_comment".to_owned(), 1);
    drop(state);
    let report = world.lift();
    assert!(merged(&report), "{report:?}");
    assert_eq!(world.value("rule Security"), "2");
    assert_eq!(world.unrestored().len(), 0);
    assert_eq!(world.notes(PR).len(), 1);
}

#[test]
fn a_cached_status_needs_the_title_save_and_a_refused_recheck_lifts_nothing() {
    let world = world();
    world.forge.script_refusal("save_title", FailureKind::Other, "502");
    let report = world.lift();
    assert!(not_sent(&report), "{report:?}");
    assert!(!world.merged());
    assert_eq!(world.value("rule Security"), "2");
    let refused = self::world();
    refused.forge.state().failing.insert("approval_policy".to_owned());
    let report = refused.lift();
    assert!(lines(&report)[0].starts_with("lifted none\tthe requirement is kept unreadable"));
    assert!(
        !refused
            .calls()
            .iter()
            .any(|call| call.starts_with("write approval"))
    );
}

#[test]
fn other_mrs_are_paused_and_set_again_with_their_options() {
    let world = world();
    world.add_other(13, "main");
    world.add_other(14, "release");
    let report = world.lift();
    assert!(merged(&report), "{report:?}");
    assert_eq!(lines(&report)[0], "paused\t!13");
    let calls = world.calls();
    assert!(calls.contains(&"cancel auto-merge !13".to_owned()));
    assert!(calls.contains(&format!(
        "set auto-merge !13 {:040} merge_when_pipeline_succeeds squash=true remove=true force=false",
        13
    )));
    assert!(!calls.iter().any(|call| call.contains("!14")));
    assert!(world.notes("g/p!13")[0].contains("paused this MR's auto-merge"));
}

/// Its landing merges it, and a hold that came meanwhile could not stop a merge of the
/// forge's own.
#[test]
fn another_mr_of_the_step_is_not_set_to_auto_merge_again() {
    for restore_fails in [false, true] {
        let mut world = world();
        world.own.push("g/p!13".to_owned());
        world.add_other(13, "main");
        world.add_other(14, "main");
        if restore_fails {
            let failure = Failure::new(FailureKind::Denied, "403");
            world.project(|project| {
                project.cancel_answers.insert(14, (false, failure));
            });
        }
        let report = world.lift();
        assert_eq!(merged(&report), !restore_fails, "{report:?}");
        let calls = world.calls();
        assert!(calls.contains(&"cancel auto-merge !13".to_owned()));
        let set = |iid: u32| {
            let start = format!("set auto-merge !{iid}");
            calls.iter().any(|call| call.starts_with(&start))
        };
        assert!(!set(13), "{calls:?}");
        assert_eq!(set(14), !restore_fails, "{calls:?}");
        let notes = world.notes("g/p!13");
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(notes[0].contains("It isn't set again: larch merges this MR itself"));
        let told = "auto-merge not set again\t!13";
        assert_eq!(
            lines(&report).iter().filter(|line| line.contains(told)).count(),
            1,
            "{report:?}"
        );
        for path in world.unrestored() {
            world.restore_later(&path);
        }
        assert!(!world.calls().iter().any(|call| call.starts_with("set auto-merge !13")));
    }
}

#[test]
fn one_set_during_the_window_is_paused_before_the_merge() {
    let world = world();
    world.add_other(15, "main");
    world.project(|project| project.auto_merge.get_mut(&15).expect("mr").set = false);
    let forge = Arc::clone(&world.forge);
    world.forge.state().before.insert(
        "save_title".to_owned(),
        CallHook(Box::new(move || {
            let mut state = forge.state();
            let project = state.lift_projects.get_mut("g/p").expect("project");
            project.auto_merge.get_mut(&15).expect("mr").set = true;
        })),
    );
    let report = world.lift();
    assert!(merged(&report), "{report:?}");
    assert_eq!(lines(&report)[0], "paused\t!15");
    let calls = world.calls();
    let cancel = calls.iter().position(|call| call == "cancel auto-merge !15");
    let merge = calls.iter().position(|call| call.starts_with("merge g/p!12"));
    assert!(cancel.is_some() && cancel < merge, "{calls:?}");
    assert!(calls.iter().any(|call| call.starts_with("set auto-merge !15")));
}

#[test]
fn a_403_cancel_ends_the_window_and_that_mr_is_never_set_again() {
    let world = world();
    world.add_other(13, "main");
    world
        .forge
        .state()
        .lift_projects
        .get_mut("g/p")
        .expect("project")
        .cancel_answers
        .insert(13, (false, Failure::new(FailureKind::Denied, "403")));
    let report = world.lift();
    assert!(not_sent(&report), "{report:?}");
    assert!(lines(&report)[0].starts_with("lifted none\tthe cancel of !13 was refused"));
    assert!(!world.calls().iter().any(|call| call.contains("!13")));
    assert!(!world.merged());
}

#[test]
fn a_406_with_auto_merge_unset_drops_it_and_a_lost_answer_is_set_again() {
    let world = world();
    world.add_other(13, "main");
    world.add_other(14, "main");
    {
        let mut state = world.forge.state();
        let project = state.lift_projects.get_mut("g/p").expect("project");
        project
            .cancel_answers
            .insert(13, (true, Failure::new(FailureKind::Rejected, "406")));
        project
            .cancel_answers
            .insert(14, (true, Failure::new(FailureKind::Timeout, "timed out")));
    }
    let report = world.lift();
    assert!(merged(&report), "{report:?}");
    assert_eq!(lines(&report)[0], "paused\t!14");
    let calls = world.calls();
    assert!(!calls.iter().any(|call| call.starts_with("set auto-merge !13")));
    assert!(calls.iter().any(|call| call.starts_with("set auto-merge !14")));
}

#[test]
fn a_rule_with_no_branches_pauses_every_branch_and_merge_trains_lift_nothing() {
    let world = world();
    world
        .forge
        .state()
        .lift_projects
        .get_mut("g/p")
        .expect("project")
        .settings = vec![setting("rule Security", "2", &[])];
    world.add_other(14, "release");
    let report = world.lift();
    assert_eq!(lines(&report)[0], "paused\t!14");
    let trains = self::world();
    if let Some(FakeApprovalBranch::GitLab(branch)) =
        trains.forge.state().approval_branches.get_mut("g/p:main")
    {
        branch.merge_trains = Some(true);
    }
    let report = trains.lift();
    assert_eq!(lines(&report), ["lifted none\tthe requirement is kept merge trains"]);
    assert!(
        !trains
            .calls()
            .iter()
            .any(|call| call.starts_with("write approval"))
    );
}

#[test]
fn a_failed_restore_is_left_lifted_and_approvals_restore_finishes_it() {
    let world = world();
    world.add_other(13, "main");
    // The lift's write passes; the restore's write is refused.
    world.forge.state().pass_first.insert("write_approval".to_owned(), 1);
    world.forge.state().fail_times.insert("write_approval".to_owned(), 1);
    let report = world.lift();
    assert!(report.left_lifted, "{report:?}");
    assert!(lines(&report).contains(&
        "left lifted\trule Security\t0\tset `rule Security` back to 2".to_owned()));
    assert!(world.lock().exists());
    let left = world.unrestored();
    assert_eq!(left.len(), 1);
    assert_eq!(world.value("rule Security"), "0");
    // The paused MR stays paused until every setting reads back.
    assert!(!world.calls().iter().any(|call| call.starts_with("set auto-merge")));
    // No second note claims a restore while a setting is still lifted.
    assert_eq!(world.notes(PR).len(), 1, "{:?}", world.notes(PR));
    // A later process: the lifting one is gone.
    let (restored, _) = world.restore_as(&left[0], PID + 1, &nobody_holds);
    assert_eq!(restored, RestoreWord::Restored);
    assert_eq!(world.value("rule Security"), "2");
    assert!(world.calls().iter().any(|call| call.starts_with("set auto-merge !13")));
    assert_eq!(world.unrestored().len(), 0);
    assert!(!world.lock().exists());
    // The restore that finished posts the second note, naming the paused MR.
    let notes = world.notes(PR);
    assert_eq!(notes.len(), 2, "{notes:?}");
    assert!(notes[1].starts_with("larch restored the approval settings"));
    assert!(notes[1].contains("Auto-merge paused meanwhile: !13."), "{notes:?}");
    assert_eq!(
        world.restore_as(&left[0], PID + 1, &nobody_holds).0,
        RestoreWord::AlreadyRestored
    );
    assert_eq!(world.notes(PR).len(), 2);
}

#[test]
fn a_lift_killed_in_the_window_is_put_back_by_approvals_restore() {
    let world = world();
    world.add_other(13, "main");
    // A KILL inside the window leaves the state file and the lock as they
    // are at the title save: settings lifted, !13 paused, no outcome yet.
    let copied: Arc<Mutex<Vec<(PathBuf, String)>>> = Arc::default();
    let (dir, lock) = (world.settings.state_dir.clone(), world.lock());
    let keep = Arc::clone(&copied);
    world.forge.state().before.insert(
        "save_title".to_owned(),
        CallHook(Box::new(move || {
            let mut files = disk::unrestored(&dir, None).expect("listed");
            files.push(lock.clone());
            let mut kept = keep.lock().expect("copied");
            for file in files {
                let text = std::fs::read_to_string(&file).expect("read");
                kept.push((file, text));
            }
        })),
    );
    let report = world.lift();
    assert!(merged(&report), "{report:?}");
    let copied = copied.lock().expect("copied").clone();
    assert_eq!(copied.len(), 2, "{copied:?}");
    for (file, text) in &copied {
        std::fs::write(file, text).expect("put back");
    }
    world.project(|project| {
        project.settings[0].value = "0".to_owned();
        project.auto_merge.get_mut(&13).expect("mr").set = false;
    });
    let left = world.unrestored();
    assert_eq!(left.len(), 1);
    let notes = world.notes(PR).len();
    let sets = |world: &World| {
        world
            .calls()
            .iter()
            .filter(|call| call.starts_with("set auto-merge !13"))
            .count()
    };
    let before = sets(&world);
    // The killed pid is dead.
    let (restored, _) = world.restore_as(&left[0], PID + 1, &nobody_holds);
    assert_eq!(restored, RestoreWord::Restored);
    assert_eq!(world.value("rule Security"), "2");
    assert_eq!(sets(&world), before + 1);
    assert!(world.notes(PR)[notes].starts_with("larch restored the approval settings"));
    assert!(!world.lock().exists());
    assert_eq!(world.unrestored().len(), 0);
}

fn in_window(world: &World, operation: &str, edit: fn(&mut FakeLiftProject)) {
    let forge = Arc::clone(&world.forge);
    world.forge.state().before.insert(
        operation.to_owned(),
        CallHook(Box::new(move || {
            edit(forge.state().lift_projects.get_mut("g/p").expect("project"));
        })),
    );
}

/// What the MR can turn into while a lift runs, and the lift's words for it.
const CHANGES: [(&str, &str); 5] = [
    ("behind", "the target advanced past the head's base"),
    ("moved", "head moved to cccccccccccccccccccccccccccccccccccccccc"),
    ("closed", "not open"),
    ("draft", "not ready"),
    ("retargeted", "the MR's target is now release"),
];

/// Turn PR 12 into `what` just before the call of `operation` after `skip`
/// more.
fn turn(forge: &Arc<FakeRunForge>, operation: &'static str, skip: u32, what: &'static str) {
    let next = Arc::clone(forge);
    let hook = move || {
        if skip > 0 {
            return turn(&next, operation, skip - 1, what);
        }
        let mut state = next.state();
        let item = state.changes.get_mut(PR).expect("pr");
        match what {
            "behind" => item.behind = true,
            "moved" => item.head = "c".repeat(40),
            "closed" => item.state = ChangeState::Closed,
            "draft" => item.draft = true,
            _ => "release".clone_into(&mut item.base),
        }
    };
    forge
        .state()
        .before
        .insert(operation.to_owned(), CallHook(Box::new(hook)));
}

#[test]
fn an_mr_that_changed_before_the_first_note_is_not_lifted() {
    for (what, why) in CHANGES {
        let world = world();
        world.add_other(13, "main");
        turn(&world.forge, "approval_settings", 0, what);
        let report = world.lift();
        assert_eq!(
            lines(&report),
            ["paused\t!13".to_owned(), format!("lifted none\t{why}")]
        );
        assert!(not_sent(&report) && report.again, "{report:?}");
        assert!(!report.left_lifted);
        let calls = world.calls();
        for sent in ["write approval", "merge "] {
            assert!(!calls.iter().any(|call| call.starts_with(sent)), "{calls:?}");
        }
        assert!(
            calls.iter().any(|call| call.starts_with("set auto-merge !13")),
            "{calls:?}"
        );
        assert_eq!(world.notes(PR).len(), 0, "{what}");
        assert_eq!(world.unrestored().len(), 0);
    }
}

#[test]
fn an_mr_that_changed_inside_the_window_is_not_merged() {
    for (what, why) in CHANGES {
        let world = world();
        turn(&world.forge, "save_title", 0, what);
        let report = world.lift();
        assert!(lines(&report).contains(&format!("lifted none\t{why}")), "{report:?}");
        assert!(not_sent(&report) && report.again, "{report:?}");
        assert!(!world.merged());
        assert_eq!(world.value("rule Security"), "2", "{what}: restored");
        assert_eq!(world.unrestored().len(), 0);
    }
}

#[test]
fn a_refused_method_ends_the_lift_and_restores() {
    let world = world();
    // The project allows a merge commit alone.
    world.forge.add_project("g/p");
    let asked = AtomicU64::new(0);
    let report = world.lift_asking(&answer(), MergeMethod::Squash, &|| {
        asked.fetch_add(1, Ordering::SeqCst);
        Ok(())
    });
    assert_eq!(report.result, MergeResult::MethodNotAllowed);
    assert_eq!(asked.load(Ordering::SeqCst), 1);
    assert!(!world.merged(), "{report:?}");
    assert_eq!(world.value("rule Security"), "2");
}

/// A requirement that changed since the landing's check sends no merge of its
/// own: the landing judges the MR again.
#[test]
fn a_refused_check_sends_no_merge_and_has_the_mr_read_again() {
    for (behind, why) in [
        (false, "the requirement is none"),
        (true, "the target advanced past the head's base"),
    ] {
        let world = world();
        let forge = Arc::clone(&world.forge);
        world.forge.state().before.insert(
            "approval_requirement".to_owned(),
            CallHook(Box::new(move || {
                let mut state = forge.state();
                if behind {
                    state.changes.get_mut(PR).expect("pr").mergeable = Mergeability::Behind;
                } else {
                    state.owed.insert(PR.to_owned(), false);
                }
            })),
        );
        let report = world.lift();
        assert_eq!(lines(&report), [format!("lifted none\t{why}")]);
        assert!(not_sent(&report) && report.again, "{report:?}");
        assert_eq!(world.calls(), [format!("lift {PR}")]);
    }
}

#[test]
fn a_setting_changed_or_deleted_in_the_window_is_left_and_a_differing_read_back_aborts() {
    let changed = world();
    in_window(&changed, "save_title", |project| {
        project.settings[0].value = "1".to_owned();
    });
    let report = changed.lift();
    assert!(lines(&report).contains(&"changed, left\trule Security".to_owned()), "{report:?}");
    // Nothing was put back, so neither the report nor the note says so.
    assert!(!lines(&report).iter().any(|line| line.starts_with("restored")), "{report:?}");
    let note = changed.notes(PR).pop().expect("the second note");
    assert!(note.starts_with("larch put back none of the approval settings"), "{note}");
    assert!(note.contains("Changed by someone meanwhile, and left so: rule Security."), "{note}");
    assert_eq!(changed.value("rule Security"), "1");
    assert_eq!(changed.unrestored().len(), 0);
    let deleted = world();
    in_window(&deleted, "save_title", |project| project.settings.clear());
    let report = deleted.lift();
    assert!(lines(&report).contains(&"changed, left\trule Security".to_owned()), "{report:?}");
    let differs = world();
    in_window(&differs, "write_approval", |project| {
        project.settings[0].rest = "users=carol".to_owned();
    });
    let report = differs.lift();
    assert!(not_sent(&report), "{report:?}");
    assert_eq!(
        lines(&report),
        [
            "lifted none\trule Security reads back other than lifted",
            "differs\trule Security",
            "restored\trule Security\t0",
        ]
    );
    assert_eq!(differs.value("rule Security"), "2");
    assert!(!differs.merged());
}

#[test]
fn the_window_cap_passing_before_the_merge_merges_nothing() {
    let world = world();
    // A rule the lift does not cover keeps the approval owed.
    world.project(|project| project.settings.push(setting("rule Other", "1", &["main"])));
    let report = world.lift();
    assert!(not_sent(&report), "{report:?}");
    assert!(lines(&report).contains(
        &"lifted none\tthe window's cap passed before the merge".to_owned()
    ));
    assert!(!world.merged());
    assert_eq!(world.value("rule Security"), "2");
    assert_eq!(world.unrestored().len(), 0);
}

#[test]
fn term_before_the_lift_and_inside_the_window_both_restore() {
    let world = world();
    world.term.store(true, Ordering::SeqCst);
    let report = world.lift();
    assert_eq!(lines(&report), ["lifted none\tinterrupted by a signal"]);
    assert_eq!(world.files().len(), 0);
    let inside = self::world();
    let term = Arc::clone(&inside.term);
    inside.forge.state().before.insert(
        "save_title".to_owned(),
        CallHook(Box::new(move || term.store(true, Ordering::SeqCst))),
    );
    let report = inside.lift();
    assert!(not_sent(&report), "{report:?}");
    assert!(lines(&report).contains(&"lifted none\tinterrupted by a signal".to_owned()));
    assert_eq!(inside.value("rule Security"), "2");
    assert!(!inside.merged());
    assert_eq!(inside.unrestored().len(), 0);
    assert!(!inside.lock().exists());
}

#[test]
fn a_stop_during_the_rule_s_lookup_lifts_nothing() {
    let world = world();
    let term = Arc::clone(&world.term);
    world.before("rule_id", move || term.store(true, Ordering::SeqCst));
    world.project(|project| {
        project.merged_at.insert(16, 1_800_000_000);
    });
    let report = world.lift();
    assert!(not_sent(&report), "{report:?}");
    assert_eq!(
        lines(&report)[0],
        "lifted none\trule Security can't be lifted: failed: interrupted by a signal"
    );
    assert!(!world.calls().iter().any(|call| call.starts_with("write approval")));
    assert_eq!(world.value("rule Security"), "2");
    assert_eq!(world.unrestored().len(), 0);
    // So neither the report nor the note tells of a restore.
    assert_eq!(lines(&report).len(), 1, "{report:?}");
    let note = world.notes(PR).pop().expect("the second note");
    assert!(note.starts_with("larch lifted none of the approval settings"), "{note}");
    assert!(!note.contains("Merged while"), "{note}");
}

#[test]
fn a_lift_killed_before_its_window_opened_tells_of_no_restore() {
    let world = world();
    let left = world.left_lifted();
    let mut state = disk::read_state(&left).expect("state");
    state.window_opened = None;
    state.window_closed = None;
    disk::write_state(&left, &state).expect("write");
    world.project(|project| project.settings[0].value = "2".to_owned());
    assert_eq!(world.restore_later(&left), (RestoreWord::Restored, Vec::new()));
}

#[test]
fn a_lost_write_of_a_merged_mr_s_rule_is_told_as_left_lifted() {
    let world = world();
    world.project(|project| project.settings[0].mr_rule = true);
    let forge = Arc::clone(&world.forge);
    world.before("rule_id", move || {
        let mut state = forge.state();
        let project = state.lift_projects.get_mut("g/p").expect("project");
        project.settings[0].value = "0".to_owned();
        state.changes.get_mut(PR).expect("the MR").state = ChangeState::Merged;
        state.fail_times.insert("write_approval".to_owned(), 1);
    });
    let report = world.lift();
    assert!(lines(&report).contains(&"merged, left\trule Security".to_owned()), "{report:?}");
    let note = world.notes(PR).pop().expect("the second note");
    assert!(note.starts_with("larch put back none of the approval settings"), "{note}");
    assert!(note.contains("Left lifted on this merged MR: rule Security."), "{note}");
}

#[test]
fn a_paused_mr_is_restored_only_once_it_reads_back_set() {
    // What the MR reads as after a set that answered success.
    for what in ["paused", "moved", "merged", "unread"] {
        let world = world();
        world.add_other(13, "main");
        let forge = Arc::clone(&world.forge);
        world.before("set_auto_merge", move || {
            let after = Arc::clone(&forge);
            let read = move || {
                let mut state = after.state();
                let mr = state.changes.get_mut("g/p!13").expect("!13");
                match what {
                    "moved" => mr.head = "d".repeat(40),
                    "merged" => mr.state = ChangeState::Merged,
                    "unread" => {
                        state.fail_times.insert("read_auto_merge".to_owned(), 1);
                    }
                    _ => {
                        let project = state.lift_projects.get_mut("g/p").expect("project");
                        project.auto_merge.get_mut(&13).expect("mr").set = false;
                    }
                }
            };
            let mut state = forge.state();
            state
                .before
                .insert("read_auto_merge".to_owned(), CallHook(Box::new(read)));
        });
        let report = world.lift();
        assert!(merged(&report), "{report:?}");
        let found = lines(&report);
        let not_set = |why: &str| found.contains(&format!("auto-merge not set again\t!13: {why}"));
        match what {
            "paused" => assert!(not_set("it reads back not set"), "{found:?}"),
            "moved" => assert!(not_set("its head moved"), "{found:?}"),
            "merged" => assert!(!found.iter().any(|line| line.contains("auto-merge")), "{found:?}"),
            _ => assert!(
                found.iter().any(|line| line.starts_with("auto-merge unresolved\t!13: ")),
                "{found:?}"
            ),
        }
        let left = what == "unread";
        assert_eq!((report.left_lifted, world.unrestored().len()), (left, usize::from(left)));
        if left {
            // The next landing's recovery reads it back.
            assert_eq!(world.recover(), Recovery::Clear(vec![
                "restored\trule Security\t0".to_owned(),
            ]));
            assert_eq!(world.unrestored().len(), 0);
        }
    }
}

#[test]
fn a_restore_goes_to_the_recorded_project_wherever_it_is_now() {
    // The old path answers with a move, as another project's, or not at all, as
    // after a move of its group.
    for old in ["moved", "another", "gone"] {
        for by_landing in [false, true] {
            let world = world();
            world.add_other(13, "main");
            let left = world.left_lifted();
            world.forge.move_lift_project("g/p", "g/new");
            if old != "moved" {
                world.forge.state().moved_projects.clear();
            }
            if old == "another" {
                let mut other = world.forge.state().lift_projects["g/new"].clone();
                other.id = 43;
                world.forge.state().lift_projects.insert("g/p".to_owned(), other);
                world.forge.add_change(PR, "feature", &head());
            }
            let (rules, notes) = (left_values(&world), world.notes("g/new!12").len());
            let restored = ReportLine::Restored {
                what: "rule Security".to_owned(),
                seconds: 0,
            };
            if by_landing {
                let act = |run: &LiftRun<'_>| block_on(recover(run, "g/new!12"));
                let recovery = world.run_as(PID + 1, &nobody_holds, act);
                assert_eq!(recovery, Recovery::Clear(vec![restored.to_string()]), "{old}");
            } else {
                assert_eq!(world.restore_later(&left), (RestoreWord::Restored, vec![restored]), "{old}");
            }
            assert_eq!(rules.0, "0");
            let now = left_values(&world);
            // Another project at the old path keeps what it has.
            assert_eq!(now, ("2".to_owned(), rules.1), "{old}");
            if old == "another" {
                assert_eq!(world.notes(PR), Vec::<String>::new());
            }
            assert_eq!(world.notes("g/new!12").len(), notes + 1);
            let state = world.forge.state();
            assert!(state.lift_projects["g/new"].auto_merge[&13].set);
            drop(state);
            assert_eq!((world.unrestored().len(), world.lock().exists()), (0, false));
        }
    }
}

/// `rule Security` of the project at `g/new`, and of the one at `g/p`.
fn left_values(world: &World) -> (String, Option<String>) {
    let state = world.forge.state();
    let value = |path| {
        let project = state.lift_projects.get(path)?;
        Some(project.settings[0].value.clone())
    };
    (value("g/new").expect("the project"), value("g/p"))
}

#[test]
fn a_restore_with_no_proof_of_its_project_writes_nothing() {
    // The recorded number names no project, is another host's, or GitLab doesn't
    // answer.
    for proof in ["none", "other", "unread"] {
        let world = world();
        let left = world.left_lifted();
        let before = std::fs::read(&left).expect("state");
        match proof {
            "none" => world.project(|project| project.id = 43),
            "other" => world.project(|project| "git.other".clone_into(&mut project.host)),
            _ => {
                let failing = &mut world.forge.state().failing;
                failing.insert("project_by_id".to_owned());
            }
        }
        let calls = world.calls().len();
        let act = |run: &LiftRun<'_>| block_on(restore_state(run, &left));
        let why = world.run_as(PID + 1, &nobody_holds, act).expect_err(proof);
        if proof == "other" {
            let told = "project 42 was read on git.other, not on gitlab.example.com";
            assert!(why.contains(told), "{why}");
        } else {
            assert!(why.contains("project 42 on gitlab.example.com can't be read: "), "{why}");
        }
        assert_eq!(world.calls().len(), calls, "{:?}", world.calls());
        assert_eq!(world.value("rule Security"), "0");
        assert_eq!(std::fs::read(&left).expect("state"), before, "still outstanding");
        assert_eq!(world.unrestored(), std::slice::from_ref(&left));
    }
}

/// The project moves to `to`, and another one gets its path `from`.
fn move_and_reuse(forge: &FakeRunForge, from: &str, to: &str) {
    forge.move_lift_project(from, to);
    let mut state = forge.state();
    state.moved_projects.clear();
    let mut other = state.lift_projects[to].clone();
    other.id = 43;
    state.lift_projects.insert(from.to_owned(), other);
}

#[test]
fn a_second_move_during_a_restore_changes_nothing_of_it() {
    let world = world();
    world.add_other(13, "main");
    let left = world.left_lifted();
    world.forge.move_lift_project("g/p", "g/new");
    let forge = Arc::clone(&world.forge);
    world.before("write_approval", move || {
        move_and_reuse(&forge, "g/new", "g/last");
        forge.add_change("g/new!12", "feature", &head());
    });
    assert_eq!(world.restore_later(&left).0, RestoreWord::Restored);
    let state = world.forge.state();
    let settled = |path: &str| {
        let project = &state.lift_projects[path];
        (project.settings[0].value.clone(), project.auto_merge[&13].set)
    };
    assert_eq!(settled("g/last"), ("2".to_owned(), true));
    assert_eq!(settled("g/new"), ("0".to_owned(), false), "another project's");
    drop(state);
    assert_eq!(world.unrestored().len(), 0);
    // The note follows the project too.
    assert_eq!(world.notes("g/new!12"), Vec::<String>::new());
    let note = world.notes("g/last!12").pop().expect("a note");
    assert!(note.starts_with("larch restored the approval settings"), "{note}");
}

#[test]
fn a_recovery_that_leaves_something_names_the_mr_where_it_is_now() {
    for read in [true, false] {
        let world = world();
        let left = world.left_lifted();
        world.forge.move_lift_project("g/p", "g/new");
        let forge = Arc::clone(&world.forge);
        world.before("rule_id", move || {
            move_and_reuse(&forge, "g/new", "g/last");
            let mut state = forge.state();
            state.fail_times.insert("write_approval".to_owned(), 1);
            if !read {
                state.failing.insert("project_by_id".to_owned());
            }
        });
        let act = |run: &LiftRun<'_>| block_on(recover(run, "g/new!12"));
        let lines = match world.run_as(PID + 1, &nobody_holds, act) {
            Recovery::Left { change, report } if read => {
                assert_eq!(change, "g/last!12");
                report.lines
            }
            Recovery::Unknown { lines, why } if !read => {
                assert!(why.ends_with("left lifted, and its project can't be read"), "{why}");
                lines
            }
            other => panic!("{other:?}"),
        };
        assert!(lines[0].starts_with("left lifted\trule Security\t"), "{lines:?}");
        assert_eq!(world.unrestored(), [left]);
    }
}

#[test]
fn a_restore_after_a_move_in_the_window_reaches_nothing_at_the_old_path() {
    let world = world();
    let forge = Arc::clone(&world.forge);
    world.before("save_title", move || {
        move_and_reuse(&forge, "g/p", "g/new");
        forge.add_change(PR, "feature", &head());
    });
    let report = world.lift();
    assert!(!report.left_lifted, "{report:?}");
    let state = world.forge.state();
    assert_eq!(state.lift_projects["g/new"].settings[0].value, "2");
    assert_eq!(state.lift_projects["g/p"].settings[0].value, "0", "another project's");
    drop(state);
    assert_eq!(world.notes(PR), Vec::<String>::new());
    assert_eq!(world.notes("g/new!12").len(), 2);
}

#[test]
fn a_landing_trusts_no_state_file_that_records_another_project() {
    let world = world();
    let left = world.left_lifted();
    let mut state = disk::read_state(&left).expect("state");
    state.project_id = 43;
    disk::write_state(&left, &state).expect("write");
    let calls = world.calls().len();
    let recovery = world.recover();
    let Recovery::Unknown { why, .. } = &recovery else {
        panic!("{recovery:?}");
    };
    assert!(why.ends_with(": it records another project than its name"), "{why}");
    // `approvals restore` neither.
    let act = |run: &LiftRun<'_>| block_on(restore_state(run, &left));
    let why = world.run_as(PID + 1, &nobody_holds, act).expect_err("another");
    assert!(why.ends_with(": it records another project than its name"), "{why}");
    assert_eq!(world.calls().len(), calls);
    assert_eq!(world.unrestored(), [left]);
}

#[test]
fn a_lift_that_wrote_nothing_tells_of_no_restore() {
    let world = world();
    world.forge.state().fail_times.insert("post_comment".to_owned(), 1);
    let report = world.lift();
    assert!(not_sent(&report) && !report.left_lifted, "{report:?}");
    let told = lines(&report);
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].starts_with("lifted none\tthe first note was refused: "), "{told:?}");
}

#[test]
fn a_later_restore_names_what_an_earlier_one_left_as_changed() {
    let world = world();
    world.add_other(13, "main");
    let left = world.left_lifted();
    world.project(|project| project.settings[0].value = "1".to_owned());
    world.forge.state().fail_times.insert("read_auto_merge".to_owned(), 1);
    let changed = ReportLine::ChangedLeft("rule Security".to_owned());
    let (first, lines) = world.restore_later(&left);
    assert!(first == RestoreWord::Left && lines.contains(&changed), "{lines:?}");
    let (second, lines) = world.restore_later(&left);
    assert_eq!((second, lines), (RestoreWord::ChangedLeft, vec![changed]));
}

#[test]
fn an_mr_s_own_rule_is_judged_by_the_project_s_own_mr() {
    // The project moved, and the MR of the same number at its old path is merged.
    let world = world();
    let rule = ApprovalSetting { mr_rule: true, ..setting("MR rule m", "0", &[]) };
    world.project(|project| {
        project.settings[0].value = "0".to_owned();
        project.mr_rules.insert(PR.to_owned(), vec![rule]);
    });
    move_and_reuse(&world.forge, "g/p", "g/new");
    world.forge.add_change(PR, "feature", &head());
    world.forge.state().changes.get_mut(PR).expect("theirs").state = ChangeState::Merged;
    let mut state = LiftState::new("gitlab.example.com".to_owned(), 42, 12, head(), PID);
    PR.clone_into(&mut state.change);
    state.settings.push(RecordedSetting {
        name: "MR rule m".to_owned(),
        original: "1".to_owned(),
        lifted: "0".to_owned(),
        rest: "users=alice".to_owned(),
        mr_rule: true,
        outcome: None,
    });
    let dir = &world.settings.state_dir;
    let left = state_path(dir, "gitlab.example.com", 42, "20261217T000000Z", PID);
    disk::write_state(&left, &state).expect("write");
    assert_eq!(world.restore_later(&left).0, RestoreWord::Restored);
    let state = world.forge.state();
    assert_eq!(state.lift_projects["g/new"].mr_rules["g/new!12"][0].value, "1");
}

#[test]
fn a_state_file_that_names_two_mrs_restores_nothing() {
    let world = world();
    let left = world.left_lifted();
    let mut state = disk::read_state(&left).expect("state");
    "g/p!13".clone_into(&mut state.change);
    disk::write_state(&left, &state).expect("write");
    let act = |run: &LiftRun<'_>| block_on(restore_state(run, &left));
    let why = world.run_as(PID + 1, &nobody_holds, act).expect_err("two MRs");
    assert!(why.ends_with(": no MR is recorded"), "{why}");
    assert_eq!(world.value("rule Security"), "0");
}

#[test]
fn a_project_that_moves_in_the_window_is_restored_by_the_same_lift() {
    let world = world();
    world.add_other(13, "main");
    let forge = Arc::clone(&world.forge);
    // Once the settings are lifted, at the wait for GitLab to see it.
    world.before("save_title", move || {
        let moves = Arc::clone(&forge);
        let hook = CallHook(Box::new(move || {
            moves.move_lift_project("g/p", "g/new");
            let mut state = moves.state();
            let place = state.moved_projects["g/p"].clone();
            state
                .refusals
                .insert("approval_owed".to_owned(), [Failure::moved(place)].into());
        }));
        forge.state().before.insert("approval_owed".to_owned(), hook);
    });
    let started = world.clock.load(Ordering::SeqCst);
    let report = world.lift();
    assert!(not_sent(&report), "{report:?}");
    let told = lines(&report);
    assert!(told.iter().any(|line| line.contains("has moved to g/new")), "{told:?}");
    assert!(told.contains(&"restored\trule Security\t0".to_owned()), "{told:?}");
    assert!(!report.left_lifted);
    // Nothing was waited for with the settings lifted.
    assert_eq!(world.clock.load(Ordering::SeqCst), started);
    let state = world.forge.state();
    let project = &state.lift_projects["g/new"];
    assert_eq!(project.settings[0].value, "2");
    assert!(project.auto_merge[&13].set);
    drop(state);
    assert_eq!((world.unrestored().len(), world.lock().exists()), (0, false));
}

#[test]
fn a_failed_recovery_names_the_paused_mrs_though_its_state_file_is_gone() {
    let world = world();
    world.add_other(13, "main");
    let left = world.left_lifted();
    world.forge.state().failing.insert("write_approval".to_owned());
    world.before("write_approval", move || {
        std::fs::remove_file(&left).expect("remove");
        std::fs::create_dir(&left).expect("unreadable");
    });
    let recovery = world.recover();
    let Recovery::Left { change, report } = recovery else {
        panic!("{recovery:?}");
    };
    assert_eq!(change, PR);
    assert_eq!(lines(&report)[0], "paused\t!13");
    let (line, _) = block_on(end_left_lifted(&*world.forge, "unknown", &change, &report))
        .expect("an incident");
    assert!(
        line.starts_with(
            "blocked left-lifted g/p!12: rule Security 0 set `rule Security` back to 2; paused !13; "
        ),
        "{line}"
    );
}

#[test]
fn a_recovery_that_fails_at_a_later_file_keeps_the_lines_of_the_first() {
    let world = world();
    let left = world.left_lifted();
    world.project(|project| {
        project.merged_at.insert(16, 1_800_000_000);
    });
    let later = left.with_file_name("gitlab.example.com_42.20990101T000000Z.1.json");
    std::fs::write(&later, "{").expect("write");
    let recovery = world.recover();
    let Recovery::Unknown { lines, why } = recovery else {
        panic!("{recovery:?}");
    };
    assert_eq!(lines, ["merged in the window\t!16", "restored\trule Security\t0"]);
    assert!(why.contains("20990101T000000Z"), "{why}");
    assert_eq!(world.unrestored(), [later]);
}

#[test]
fn the_fourth_lift_of_one_mr_is_refused_and_a_refused_first_note_counts_none() {
    let world = world();
    world.forge.script_refusal("post_comment", FailureKind::Denied, "403");
    let report = world.lift();
    assert!(lines(&report)[0].starts_with("lifted none\tthe first note was refused"));
    for _ in 0..3 {
        world.forge.state().changes.get_mut(PR).expect("pr").state = ChangeState::Open;
        world.forge.state().owed.insert(PR.to_owned(), true);
        let report = world.lift();
        assert!(merged(&report), "{report:?}");
    }
    world.forge.state().changes.get_mut(PR).expect("pr").state = ChangeState::Open;
    world.forge.state().owed.insert(PR.to_owned(), true);
    world.add_other(13, "main");
    let calls = world.calls().len();
    let notes = world.notes(PR).len();
    let report = world.lift();
    assert_eq!(lines(&report), ["lifted none\tthe lifts-per-PR cap (3) is used"]);
    assert!(!world.merged());
    // Nothing is paused, noted or written before the cap is read.
    assert_eq!(world.notes(PR).len(), notes);
    assert_eq!(world.notes("g/p!13"), Vec::<String>::new());
    let after = &world.calls()[calls..];
    assert_eq!(after, ["lift g/p!12"], "{after:?}");
}

#[test]
fn the_mr_s_own_rules_are_left_on_a_merged_mr_and_a_satisfied_one_is_never_written() {
    let world = world();
    {
        let mut state = world.forge.state();
        if let Some(FakeApprovalBranch::GitLab(branch)) = state.approval_branches.get_mut("g/p:main")
        {
            branch.rules = Some(Vec::new());
        }
        state.approval_changes.insert(
            PR.to_owned(),
            larch_test_support::FakeApprovalChange::GitLab(
                larch_core::implement_epic::approvals::GitLabChange {
                    pr: larch_core::implement_epic::approvals::PrState::default(),
                    overwritten: Some(true),
                    mr_rules: Some(vec![
                        larch_core::implement_epic::approvals::MrRule {
                            name: "Owners".to_owned(),
                            kind: RuleKind::Regular,
                            required: 1,
                            approved: false,
                            hidden_groups: false,
                            policy: None,
                        },
                    ]),
                    changes_requested: Some(false),
                    blocking_threads: Some(false),
                    pipeline: Some(None),
                    approval_owed: None,
                },
            ),
        );
        let project = state.lift_projects.get_mut("g/p").expect("project");
        project.settings.clear();
        let mut owners = setting("MR rule Owners", "1", &[]);
        owners.mr_rule = true;
        let mut done = setting("MR rule Done", "1", &[]);
        done.mr_rule = true;
        done.satisfied = true;
        project.mr_rules.insert(PR.to_owned(), vec![owners, done]);
    }
    let report = world.lift();
    assert!(merged(&report), "{report:?}");
    assert!(lines(&report).contains(&"merged, left\tMR rule Owners".to_owned()));
    assert!(!world.calls().iter().any(|call| call.contains("MR rule Done")));
    assert_eq!(world.unrestored().len(), 0);
}

#[test]
fn not_authorized_after_the_lock_writes_nothing() {
    let world = world();
    world.add_other(13, "main");
    let report = world.lift_with(&answer(), &Err("a hold".to_owned()), holds);
    assert_eq!(lines(&report), ["lifted none\tno longer authorized: a hold"]);
    assert_eq!(world.calls(), ["lift g/p!12"]);
    assert!(!world.lock().exists());
}

#[test]
fn a_head_without_the_target_s_tip_is_lifted_and_merged_nowhere() {
    let world = world();
    world.forge.state().changes.get_mut(PR).expect("pr").behind = true;
    let stale = ["lifted none\tthe target advanced past the head's base"];
    assert_eq!(lines(&world.lift()), stale);
    assert!(!world.merged());
    assert_eq!(world.value("rule Security"), "2");
    // An MR that can't be read is sent no merge either.
    let world = self::world();
    world
        .forge
        .state()
        .failing
        .insert("read_change".to_owned());
    let report = lines(&world.lift());
    assert!(
        report[0].starts_with("lifted none\tthe MR can't be read"),
        "{report:?}"
    );
    assert!(!world.merged());
}

#[test]
fn a_grant_s_words_never_appear_in_any_note() {
    let world = world();
    world.add_other(13, "main");
    let grant = Authorization {
        kind: LiftKind::Grant,
        reference: "g1".to_owned(),
        words: "lift anything in private/secret-project".to_owned(),
    };
    let report = world.lift_with(&grant, &Ok(()), holds);
    assert!(merged(&report), "{report:?}");
    let notes: Vec<String> = [PR, "g/p!13"]
        .iter()
        .flat_map(|change| world.notes(change))
        .collect();
    assert!(notes[0].contains("authorized by the operator's standing grant g1."));
    assert!(notes.iter().all(|note| !note.contains("secret-project")));
}

#[test]
fn approvals_restore_skips_a_live_window_as_under_way() {
    let world = world();
    world.forge.state().pass_first.insert("write_approval".to_owned(), 1);
    world.forge.state().fail_times.insert("write_approval".to_owned(), 1);
    let report = world.lift();
    assert!(report.left_lifted);
    let left = world.unrestored();
    // The lifting process (PID) still lives.
    assert_eq!(world.restore(&left[0]).0, RestoreWord::UnderWay);
}

#[test]
fn an_earlier_run_s_leftover_lifts_nothing() {
    let world = world();
    world.forge.state().pass_first.insert("write_approval".to_owned(), 1);
    world.forge.state().fail_times.insert("write_approval".to_owned(), 1);
    assert!(world.lift().left_lifted);
    let left = world.unrestored();
    world.forge.state().changes.get_mut(PR).expect("pr").state = ChangeState::Open;
    world.forge.state().owed.insert(PR.to_owned(), true);
    // The earlier process died, so its lock is taken over.
    let report = world.lift_with(&answer(), &Ok(()), |line| {
        holder::pid(line) == Some(PID + 100)
    });
    assert_eq!(
        lines(&report),
        [format!(
            "lifted none\tleft lifted by an earlier run: {}",
            left[0].display()
        )]
    );
}

#[test]
fn other_mrs_merged_while_lifted_are_listed() {
    let world = world();
    world.project(|project| {
        project.merged_at.insert(16, 1_800_000_000);
        project.merged_at.insert(17, 1_700_000_000);
    });
    let report = world.lift();
    assert!(merged(&report), "{report:?}");
    assert!(lines(&report).contains(&"merged in the window\t!16".to_owned()), "{report:?}");
    assert!(world.notes(PR)[1].contains("Merged while the settings were lifted: !16."));
}

// ---- A landing whose lift was left behind (#9200) -------------------------

/// The open issues of `g/p` with `title`, and their bodies and comments.
fn filed(world: &World, title: &str) -> Vec<(String, String, Vec<String>)> {
    world
        .forge
        .state()
        .issues
        .iter()
        .filter(|(reference, issue)| {
            reference.starts_with("g/p#") && issue.open && issue.title == title
        })
        .map(|(reference, issue)| {
            (
                reference.clone(),
                issue.body.clone(),
                issue
                    .comments
                    .iter()
                    .map(|comment| comment.body.clone())
                    .collect(),
            )
        })
        .collect()
}

fn left_report(lines: &[&str]) -> LiftReport {
    LiftReport {
        result: MergeResult::Merged {
            commit: "c".repeat(40),
            squash_commit: None,
        },
        lines: lines.iter().map(|line| (*line).to_owned()).collect(),
        left_lifted: true,
        left_at: Some(Ok((42, PR.to_owned()))),
        merge_failure: None,
        again: false,
    }
}

#[test]
fn a_setting_left_lifted_files_an_issue_and_a_second_comments_on_it() {
    let world = world();
    world.add_other(14, "main");
    // The lift's write passes; the restore's write is refused.
    world.forge.state().pass_first.insert("write_approval".to_owned(), 1);
    world.forge.state().fail_times.insert("write_approval".to_owned(), 1);
    let report = world.lift();
    assert!(report.left_lifted, "{report:?}");
    let (line, _) = block_on(end_left_lifted(&*world.forge, "s1", PR, &report)).expect("left");
    let issues = filed(&world, SETTING_TITLE);
    assert_eq!(issues.len(), 1, "{issues:?}");
    let (issue, body, _) = &issues[0];
    assert_eq!(
        line,
        format!(
            "blocked left-lifted {PR}: rule Security 0 set `rule Security` back to 2; paused !14; issue https://forge.test/{issue}"
        )
    );
    assert!(body.contains("- `rule Security` is `0`. Restore it: set `rule Security` back to 2"), "{body}");
    assert!(body.contains("The lift paused the auto-merge of these MRs: !14."), "{body}");
    assert!(body.contains("on the machine that ran the landing"), "{body}");
    // A second left-lifted landing in the project while the issue is open.
    let (again, _) = block_on(end_left_lifted(&*world.forge, "s2", PR, &report)).expect("left");
    assert!(again.ends_with(&format!("issue https://forge.test/{issue}")), "{again}");
    let issues = filed(&world, SETTING_TITLE);
    assert_eq!(issues.len(), 1, "{issues:?}");
    assert_eq!(issues[0].2.len(), 1, "one comment: {issues:?}");
    assert!(issues[0].2[0].contains("(step `s2`)"));
}

/// Its project moved while the settings were lifted, and another one has its old
/// path when the issue is due.
#[test]
fn the_issue_of_a_lift_left_behind_is_filed_in_the_project_that_moved() {
    for readable in [true, false] {
        let world = world();
        world.forge.state().fail_times.insert("write_approval".to_owned(), 1);
        world.forge.state().pass_first.insert("write_approval".to_owned(), 1);
        let forge = Arc::clone(&world.forge);
        world.before("merge", move || {
            move_and_reuse(&forge, "g/p", "g/new");
            forge.add_project("g/new");
            if !readable {
                forge.state().failing.insert("project_by_id".to_owned());
            }
        });
        let report = world.lift();
        assert!(report.left_lifted, "{report:?}");
        assert_eq!(world.forge.state().lift_projects["g/new"].settings[0].value, "0");
        let (line, unfiled) =
            block_on(end_left_lifted(&*world.forge, "s1", PR, &report)).expect("left");
        let state = world.forge.state();
        let issues: Vec<_> = state.issues.keys().cloned().collect();
        drop(state);
        assert!(filed(&world, SETTING_TITLE).is_empty(), "the other project: {issues:?}");
        if readable {
            assert!(line.starts_with("blocked left-lifted g/new!12: rule Security 0 "), "{line}");
            assert!(line.contains("; issue https://forge.test/g/new#"), "{line}");
            assert_eq!((issues.len(), unfiled), (1, None), "{issues:?}");
        } else {
            assert!(line.starts_with("blocked left-lifted !12: rule Security 0 "), "{line}");
            assert!(line.ends_with("; issue not filed"), "{line}");
            assert!(issues.is_empty(), "{issues:?}");
            let why = unfiled.expect("a reason");
            assert!(why.starts_with("the MR's project isn't known: project 42 on "), "{why}");
        }
    }
}

/// Its project moves right before the filing, and another one gets its path:
/// that one gets no issue, after a landing and after a recovery (#10378).
#[test]
fn a_project_that_takes_the_path_before_the_filing_gets_no_issue() {
    for recovered in [false, true] {
        let world = world();
        let report = if recovered {
            world.left_lifted();
            world.forge.state().failing.insert("write_approval".to_owned());
            let recovery = world.recover();
            let Recovery::Left { report, .. } = recovery else {
                panic!("{recovery:?}");
            };
            report
        } else {
            world.forge.state().pass_first.insert("write_approval".to_owned(), 1);
            world.forge.state().fail_times.insert("write_approval".to_owned(), 1);
            world.lift()
        };
        let forge = Arc::clone(&world.forge);
        world.before("file_left_behind", move || {
            move_and_reuse(&forge, "g/p", "g/new");
            forge.add_project("g/new");
        });
        let (line, unfiled) =
            block_on(end_left_lifted(&*world.forge, "s1", PR, &report)).expect("left");
        assert!(filed(&world, SETTING_TITLE).is_empty(), "the other project");
        assert!(line.contains("; issue https://forge.test/g/new#"), "{line}");
        assert_eq!((world.forge.state().issues.len(), unfiled), (1, None));
    }
}

#[test]
fn a_merge_call_that_fails_after_the_lift_keeps_the_report_and_blocks() {
    let world = world();
    // The lift's write passes, the merge call fails, and the restore's write
    // is refused.
    world.forge.state().failing.insert("merge".to_owned());
    world.forge.state().pass_first.insert("write_approval".to_owned(), 1);
    world.forge.state().fail_times.insert("write_approval".to_owned(), 1);
    let report = world.lift();
    assert!(report.left_lifted, "{report:?}");
    // A 502 doesn't say whether the merge was taken.
    assert!(matches!(report.result, MergeResult::Unknown(_)), "{report:?}");
    assert!(!world.merged());
    assert!(lines(&report).contains(&
        "left lifted\trule Security\t0\tset `rule Security` back to 2".to_owned()));
    let (line, _) = block_on(end_left_lifted(&*world.forge, "s1", PR, &report)).expect("left");
    assert!(
        line.starts_with(&format!(
            "blocked left-lifted {PR}: rule Security 0 set `rule Security` back to 2; issue https://"
        )),
        "{line}"
    );
    assert_eq!(filed(&world, SETTING_TITLE).len(), 1);
}

#[test]
fn a_finished_restore_ends_no_landing_blocked() {
    let world = world();
    let report = world.lift();
    assert!(!report.left_lifted);
    assert_eq!(block_on(end_left_lifted(&*world.forge, "s1", PR, &report)), None);
    assert!(!world.calls().iter().any(|call| call.starts_with("create-issue")));
}

#[test]
fn unresolved_auto_merge_alone_files_the_auto_merge_issue() {
    let world = world();
    let report = left_report(&[
        "paused\t!14,!15",
        "restored\trule Security\t3",
        "auto-merge unresolved\t!15: a read timed out",
    ]);
    let (line, _) = block_on(end_left_lifted(&*world.forge, "s1", PR, &report)).expect("left");
    let issues = filed(&world, AUTO_MERGE_TITLE);
    assert_eq!(issues.len(), 1, "{issues:?}");
    assert!(line.starts_with(&format!("blocked left-lifted {PR}: !15: a read timed out; issue ")));
    let body = &issues[0].1;
    assert!(body.contains("Check each one's auto-merge"), "{body}");
    assert!(body.contains("- !15: a read timed out"), "{body}");
    assert!(!body.contains("!14"), "{body}");
}

#[test]
fn an_unfinished_end_naming_neither_asks_only_for_the_restore() {
    let world = world();
    let report = left_report(&["paused\t!14"]);
    let (line, _) = block_on(end_left_lifted(&*world.forge, "s1", PR, &report)).expect("left");
    assert!(line.starts_with(&format!("blocked left-lifted {PR}: paused !14; issue https://")), "{line}");
    let issues = filed(&world, AUTO_MERGE_TITLE);
    assert_eq!(issues.len(), 1, "{issues:?}");
    let body = &issues[0].1;
    assert!(body.contains("Run `larch implement-epic approvals restore` on the machine that ran the landing."), "{body}");
    assert!(!body.contains("Check each"), "{body}");
}

#[test]
fn a_refused_filing_is_not_filed_and_still_blocks() {
    let world = world();
    world.forge.state().failing.insert("create_issue".to_owned());
    let report = left_report(&[
        "paused\t!14",
        "left lifted\trule Security\t0\tset `rule Security` back to 2",
    ]);
    let (line, _) = block_on(end_left_lifted(&*world.forge, "s1", PR, &report)).expect("left");
    assert_eq!(
        line,
        format!("blocked left-lifted {PR}: rule Security 0 set `rule Security` back to 2; paused !14; issue not filed")
    );
    assert_eq!(filed(&world, SETTING_TITLE), Vec::new());
}
