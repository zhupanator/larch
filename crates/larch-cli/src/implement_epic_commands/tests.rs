//! Tests of the `implement-epic` verbs against the in-memory forge, on both
//! forge bindings.

mod add_guard;
mod answers_check;
mod approvals_lift;
mod approvals_read;
mod approvals_restore;
mod attempts;
mod beside_ci;
mod bound_checkpoint;
mod bound_ending;
mod bound_hand_backs;
mod broken_epic;
mod broken_session;
mod call_forms;
mod caps;
mod checks;
mod checks_after;
mod child_ends;
mod child_issues;
mod child_panel;
mod child_review;
mod chore_recovery;
mod cleanup;
mod clone;
mod closing;
mod comment_writers;
mod compiled;
mod context_slots;
mod context_tiers;
mod continuation_read;
mod continuation_replay;
mod continuation_v2;
mod cost_table;
mod deadlines;
mod deciding_alone;
mod declined;
mod divided_child;
mod dry_run;
mod elsewhere;
mod epic_check;
mod epic_homes;
mod epic_locks;
mod epic_snapshot;
mod evidence_gate;
mod evidence_model;
mod filing;
mod fixer_limit;
mod forge_rules;
mod found_v2;
mod gating;
mod grand_driver;
pub mod grand_findings;
mod grand_resolution;
mod grants;
mod handback_v2;
mod handles;
mod holds_landing;
mod interrupted_lifts;
mod job_answers;
mod kept_installation;
mod land_check;
mod landed;
mod landing_queue;
mod landing_rules;
mod landing_v2;
mod lasting;
mod late_ci;
mod late_search;
mod left_jobs;
mod lift_carry;
mod lift_section;
mod lifts;
mod lifts_landing;
mod limited_run;
mod loop_driver;
mod loop_ledger;
mod lost_private;
mod machine_places;
mod merge_in;
mod merge_target;
mod migration;
mod move_out;
mod no_own_ci_names;
mod old_epics;
mod one_owner;
mod operator_rules;
mod outside_blockers;
mod outside_writes;
mod overflow_parts;
mod owed_checks;
mod own_closes;
mod own_text;
mod owner_brief_v2;
mod owner_lift;
mod panel_briefs;
mod phase_order;
mod phases;
mod post_merge_v2;
mod prepared_round;
mod prices;
mod protocol;
mod publications;
mod publishing;
mod question_identity;
mod readers;
mod real_paths;
mod real_trees;
mod record_once;
mod record_session;
mod recovering;
mod red_epic;
mod red_main;
mod red_round;
mod reformat_proof;
mod refusals;
mod relocating;
mod remainders;
mod repair_children;
mod reply_left;
mod resume;
mod review_cli;
mod review_first;
mod reviewed_gate;
mod round_files;
mod rows;
mod same;
mod scheduler_v2;
mod scripted_access;
mod scripted_driver;
mod scripted_owner;
mod scripted_session;
mod session_command;
mod set_builtins;
mod settle;
mod settling_merged;
mod shared_notes;
mod show;
mod skill_reports;
mod skill_version;
mod spied_clis;
mod split_start;
mod step_panel;
mod tables_v2;
mod telling;
mod timeline;
mod transcripts;
mod trip_outcomes;
mod tripwire_v2;
mod waitlist_v2;
mod whole_child;
mod whole_epic;
mod whole_run;
mod work_outside;

use super::{
    Outcome, Run,
    binding::{Pace, set_test_forge},
    bindings::{set_test_env, set_test_var},
    scripted::{Compared, Formatted, LocalFuture, MergedTarget, Workspace, reformat_recheck},
};
use crate::review_engine_commands::{child_rounds::folder, driving, keeping::INPUTS};
use larch_core::{
    implement_epic::{
        ci::{Check, CheckState, Conclusion, Optional, Producer},
        forge::{ChangeState, ForgeKind, RunForge},
        reformat::Command,
        table::project_of,
    },
    review_engine::{
        fixed::{Fixed, FixedChange, FixedText},
        subject::{Commit, Place, Revision, Unit},
    },
};
use larch_test_support::{FakeRunForge, RunFolder};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

/// A workspace whose results the test chooses.
#[derive(Default)]
pub struct FakeWorkspace {
    pub formatted: Formatted,
    pub differs: Vec<String>,
    /// Why the formatters fail on the merge base.
    pub recheck_fails: Option<String>,
    pub merged_target: Option<MergedTarget>,
    /// How often a branch was formatted and pushed.
    pub pushed: std::sync::atomic::AtomicU32,
    /// The answer to the push of a formatted branch is lost.
    pub loses_push: bool,
}

impl Workspace for FakeWorkspace {
    fn merge_target<'a>(
        &'a self,
        _: &'a str,
        _: &'a str,
        _: &'a str,
        _: &'a str,
        _: &'a str,
    ) -> LocalFuture<'a, MergedTarget> {
        Box::pin(std::future::ready(
            self.merged_target
                .clone()
                .ok_or_else(|| "no merge-in scripted".to_owned()),
        ))
    }

    fn format_branch<'a>(
        &'a self,
        _: &'a str,
        _: &'a str,
        _: &'a str,
        _: &'a [Command],
        may_push: &'a (dyn Fn() -> Result<(), String> + Sync),
    ) -> LocalFuture<'a, Formatted> {
        if let Err(why) = may_push() {
            return Box::pin(std::future::ready(Err(why)));
        }
        self.pushed
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Box::pin(std::future::ready(if self.loses_push {
            Err("the push's answer was lost".to_owned())
        } else {
            Ok(self.formatted.clone())
        }))
    }

    fn recheck<'a>(
        &'a self,
        _: &'a str,
        _: &'a str,
        _: &'a str,
        _: &'a [Command],
    ) -> LocalFuture<'a, Compared> {
        let made = Compared {
            paths: self.differs.clone(),
            rest: "rest".to_owned(),
        };
        Box::pin(std::future::ready(
            self.recheck_fails.clone().map_or(Ok(made), Err),
        ))
    }
}

/// A done check.
pub fn check(name: &str, conclusion: Conclusion) -> Check {
    Check {
        job: format!("{name}-1"),
        workflow: "ci".to_owned(),
        name: name.to_owned(),
        state: CheckState::Done(conclusion),
        required: true,
        started: Some(0),
        completed: Some(60),
        url: format!("https://ci/{name}"),
        infra: None,
        cause: None,
        producer: Producer::Unknown,
        optional: Optional::No,
    }
}

/// Each of `cases` once, on GitHub and GitLab in turn: for cases that larch must
/// answer the same way on both forges.
pub fn in_turn<T>(cases: impl IntoIterator<Item = T>) -> impl Iterator<Item = (ForgeKind, T)> {
    [ForgeKind::GitHub, ForgeKind::GitLab]
        .into_iter()
        .cycle()
        .zip(cases)
}

/// Run an async block against the fake forge with a fake clock.
pub fn block_on<T>(future: impl std::future::Future<Output = T>) -> T {
    larch_adapters::runtime::LarchRuntime::new()
        .expect("runtime")
        .block_on(future)
}

/// `reformat_recheck` on the step's PR as the fake forge gives it now.
pub fn rechecked(
    world: &World,
    workspace: &FakeWorkspace,
    step: &str,
) -> Result<Vec<String>, String> {
    let (forge, pace, run) = (world.dyn_forge(), &world.pace, &world.run);
    let table = run.table()?;
    let pr = table.get(step).and_then(|step| step.mr.first());
    let change = block_on(forge.read_change(pr.ok_or("the step has no PR")?));
    let change = change.map_err(|error| error.to_string())?;
    block_on(reformat_recheck(forge, pace, run, workspace, step, change))
}

/// One test world: a fake forge of one kind and a run directory.
pub struct World {
    pub forge: Arc<FakeRunForge>,
    pub run: Run,
    pub pace: Pace,
    /// Kept so the scratch directory lives as long as the world.
    _scratch_dir: RunFolder,
    /// The scratch directory's real path, as `Run::open` resolves it.
    scratch_path: PathBuf,
}

impl World {
    pub fn new(kind: ForgeKind, epic: &str) -> Self {
        // #10100: without the runner a test took the developer's accounts, and
        // so called the installed Cursor in place of its fake one.
        assert!(
            std::env::var_os("LARCH_TEST_ISOLATED").is_some(),
            "start this test by Cargo, never its executable directly: only then do your accounts and vendor CLIs stay out of it (docs/rust-testing.md)"
        );
        let forge = Arc::new(FakeRunForge::new(kind));
        set_test_forge(Some(forge.clone() as Arc<dyn RunForge>));
        super::approvals::set_test_lift(Some((forge.clone(), "forge.test".to_owned())));
        let scratch = RunFolder::new();
        let scratch_path = std::fs::canonicalize(scratch.path()).expect("scratch path");
        set_test_env(Some(
            [(
                "HOME".to_owned(),
                scratch_path.join("home").display().to_string(),
            )]
            .into(),
        ));
        super::bindings::set_test_processes(None);
        // A brief's handle names the installation that made it.
        set_test_var(
            "CLAUDE_PLUGIN_ROOT",
            concat!(env!("CARGO_MANIFEST_DIR"), "/../.."),
        );
        let dir = scratch_path.join("run");
        std::fs::create_dir_all(dir.join("steps")).expect("run dir");
        super::locks::set_test_locks(Some(scratch_path.join("locks")));
        let run = Run { dir };
        // Plain writes: nobody else knows this folder yet.
        std::fs::write(run.path("epic"), format!("{epic}\n")).expect("epic");
        std::fs::write(run.path("session"), "1 20260101T000000Z\n").expect("session");
        std::fs::write(run.path("protocol"), "2\n").expect("protocol");
        Self {
            forge,
            run,
            pace: Pace::fake(1_000_000),
            _scratch_dir: scratch,
            scratch_path,
        }
    }

    /// Hold the run to an installation of its own (#9735): a plugin root
    /// under the scratch directory, and the loop that pins it, the run that of
    /// its one session.
    pub fn keep_installation(&self) {
        let root = self.scratch().join("plugin");
        let brief = root.join("skills/implement-epic/references/v2/owner.md");
        std::fs::create_dir_all(brief.parent().expect("parent")).expect("plugin");
        std::fs::write(brief, "An owner.\n").expect("brief");
        set_test_var("CLAUDE_PLUGIN_ROOT", &root.display().to_string());
        let looped = self.scratch().join("loop");
        super::installation::keep_running(&looped, &self.run.epic(), &root);
        let (n, key) = self.run.session();
        for (name, text) in [
            ("epic", format!("{}\n", self.run.epic())),
            ("protocol", "2\n".to_owned()),
            (
                super::ledger::LEDGER,
                format!(
                    "{}\n{n}\t{key}\t-\t-\t-\t-\t-\n",
                    larch_core::implement_epic::ledger::LEDGER_HEADER
                ),
            ),
        ] {
            std::fs::write(looped.join(name), text).expect("loop file");
        }
        super::installation::keep_in_run(&looped, &self.run.dir).expect("copy");
        let pairs = format!(
            "epic\t{}\nsession\t{n}\nid\t{key}\nloop\t{}\n",
            self.run.epic(),
            looped.display()
        );
        self.run.write("run.tsv", &pairs).expect("run.tsv");
    }

    /// A PR the forge shows merged at `head` as `commit`.
    pub fn add_merged(&self, pr: &str, branch: &str, head: &str, commit: &str) {
        self.forge.add_change(pr, branch, head);
        let mut state = self.forge.state();
        let change = state.changes.get_mut(pr).expect("change");
        change.state = ChangeState::Merged;
        change.merge_commit = Some(commit.to_owned());
        drop(state);
    }

    pub fn dyn_forge(&self) -> &dyn RunForge {
        self.forge.as_ref()
    }

    pub fn scratch(&self) -> &Path {
        &self.scratch_path
    }

    /// A Claude Code configuration directory under the scratch directory,
    /// named by `CLAUDE_CONFIG_DIR`, holding the loop driver's transcript
    /// `projects/-work/<id>.jsonl` that `CLAUDE_CODE_SESSION_ID` names.
    pub fn claude_session(&self, id: &str) -> PathBuf {
        let config = self.scratch().join("claude");
        let transcript = config.join("projects/-work").join(format!("{id}.jsonl"));
        std::fs::create_dir_all(config.join("projects/-work").join(id).join("subagents"))
            .expect("transcripts");
        std::fs::write(&transcript, "").expect("transcript");
        set_test_var("CLAUDE_CONFIG_DIR", &config.display().to_string());
        set_test_var("CLAUDE_CODE_SESSION_ID", id);
        std::fs::canonicalize(transcript).expect("transcript")
    }
}

impl Drop for World {
    fn drop(&mut self) {
        set_test_forge(None);
        super::approvals::set_test_lift(None);
        super::locks::set_test_locks(None);
        set_test_env(None);
    }
}

/// The panel probe's results with the CLIs in `down` unavailable.
pub fn panel(down: &[&str]) -> Vec<larch_core::implement_epic::panel_pins::ReviewerProbe> {
    use larch_core::implement_epic::panel_pins::{Cli, PanelPins, ReviewerProbe};
    let pins = PanelPins::shipped().expect("the shipped pins");
    Cli::ALL
        .into_iter()
        .map(|cli| ReviewerProbe {
            cli,
            models: pins.models(cli),
            unavailable: down
                .contains(&cli.as_str())
                .then(|| format!("{} is down", cli.as_str())),
            billing: cli.billing(larch_core::accounts::AccountRoute::Login),
            newer: Vec::new(),
        })
        .collect()
}

/// A review in `dir` that the `reviewed` gate passes at `heads` (comma-
/// separated, one per PR): codex's first review, its session, and a compiled
/// list with nothing blocking.
pub fn reviewed_at(dir: &Path, heads: &str) {
    for (name, text) in [
        (
            "findings-1-codex.md",
            format!("heads: {heads}\n\nresult: none\n"),
        ),
        ("triage-1.md", format!("heads: {heads}\nreviewers: codex\n")),
        ("findings-1.md", format!("heads: {heads}\n")),
        ("session-codex.md", "thread-0123456789\n".to_owned()),
    ] {
        std::fs::write(dir.join(name), text).expect("review file");
    }
}

/// [`reviewed_at`] the heads of the hand-back `text`, when it names any.
pub fn reviewed_for(dir: &Path, text: &str) {
    let head = text.lines().find_map(|line| line.strip_prefix("head: "));
    if let Some(heads) = head.filter(|heads| *heads != "-") {
        reviewed_at(dir, heads);
    }
}

/// `note` without the default-branch checks its step owes (#9792).
pub fn unowed(note: &str) -> String {
    use larch_core::implement_epic::{lift::note_without, owed_check::is_entry};
    note_without(note, is_entry)
}

/// The lines of a successful outcome.
pub fn lines(outcome: Result<Outcome, String>) -> Vec<String> {
    let outcome = outcome.expect("verb");
    assert_eq!(outcome.code, 0, "{:?}", outcome.lines);
    outcome.lines
}

/// A clone `name`, on `branch`, in the step's directory `dir`. Gives its path.
pub fn left_clone(dir: &Path, name: &str, branch: &str) -> PathBuf {
    let clone = dir.join("clones").join(name);
    std::fs::create_dir_all(clone.join(".git")).expect("a clone");
    let head = format!("ref: refs/heads/{branch}\n");
    std::fs::write(clone.join(".git/HEAD"), head).expect("HEAD");
    clone
}

/// The inputs of round 1 of the review of `step`, which was given `prs`.
pub fn review_of(run: &Run, step: &str, prs: &[&String]) {
    let commit = |digit: &str| Commit::new(&digit.repeat(40)).expect("commit");
    let change = |pr: &&String| {
        let project = project_of(pr).expect("a PR").to_owned();
        FixedChange {
            project: project.clone(),
            source: project,
            branch: "2-b".to_owned(),
            target: "main".to_owned(),
            pr: Some((*pr).clone()),
            revision: Revision {
                of: (*pr).clone(),
                base: commit("a"),
                head: commit("b"),
            },
            description: FixedChange::described("b", ""),
        }
    };
    let unit = Unit::Child {
        step: step.to_owned(),
    };
    let fixed = Fixed {
        place: Place {
            subject: run.epic(),
            unit,
            round: 1,
        },
        changes: prs.iter().map(change).collect(),
        texts: vec![FixedText::of("issue.md", "b")],
        rules: Vec::new(),
        division: larch_core::review_engine::division::Division::default(),
    };
    let dir = run.step_dir(step).expect("its folder");
    driving::save(&folder(&dir, 1), INPUTS, &fixed).expect("inputs");
}

/// References on the given forge: issue, change, and epic forms.
pub struct Names {
    pub app: &'static str,
    pub lib: &'static str,
    pub epic: &'static str,
    pub change: char,
}

pub const fn names(kind: ForgeKind) -> Names {
    match kind {
        ForgeKind::GitHub => Names {
            app: "a/app",
            lib: "a/lib",
            epic: "a/app#1",
            change: '#',
        },
        ForgeKind::GitLab => Names {
            app: "g/app",
            lib: "g/lib",
            epic: "g&1",
            change: '!',
        },
    }
}

/// Whether this run writes the golden files of the filled briefs again: only
/// where `LARCH_WRITE_V2_BRIEFS` is exactly `1`.
pub fn writes_golden_briefs() -> bool {
    is_switched_on(std::env::var_os("LARCH_WRITE_V2_BRIEFS").as_deref())
}

/// `text` with the digest of its handle, which covers the run's directory,
/// written `<digest>`.
pub fn without_digest(text: &str) -> String {
    let ends = |c: char| c == '`' || c.is_whitespace();
    text.split_inclusive(ends)
        .map(|word| {
            let name = word.trim_end_matches(ends);
            // Read from its end, since a step's name may have dots.
            let parts: Vec<&str> = name.rsplitn(4, '.').collect();
            match parts[..] {
                [digest, attempt, role, step]
                    if digest.len() == 8
                        && digest.bytes().all(|b| b.is_ascii_hexdigit())
                        && attempt.parse::<u32>().is_ok() =>
                {
                    word.replace(name, &format!("{step}.{role}.{attempt}.<digest>"))
                }
                _ => word.to_owned(),
            }
        })
        .collect()
}

/// A folder whose name a shell would take apart, and which reads like a round (#10670).
const ODD_FOLDER: &str = "round 3, it's \"$5\"";

/// The words that a shell makes of the command `call`, its program by its name.
fn words(call: &str) -> Result<Vec<String>, String> {
    match &larch_core::audit_epic_run::read::shell::programs_of(call)[..] {
        [one] => Ok([&[one.name().to_owned()], &one.arguments[..]].concat()),
        _ => Err(format!("`{call}` is not one command")),
    }
}

/// The names that the **Paths** line of `brief` gives (`brief::name_paths`), each with its
/// path as a command has it, and that line.
fn named_paths(brief: &str) -> Option<(&str, Vec<(&str, &str)>)> {
    use larch_core::implement_epic::brief::{IN_A_COMMAND, PATHS};
    let line = brief.lines().find(|line| line.starts_with(PATHS))?;
    let words: Vec<&str> = line.split('`').collect();
    let names = words.iter().enumerate();
    let names = names.filter(|(_, name)| name.starts_with('<') && name.ends_with('>'));
    let names = names.map(|(at, name)| {
        let has_both = words.get(at + 3) == Some(&IN_A_COMMAND);
        (*name, words[if has_both { at + 4 } else { at + 2 }])
    });
    Some((line, names.collect()))
}

/// A filled brief as its agent reads it: each name of its **Paths** line replaced by its
/// path, and the line left out.
fn expanded(brief: &str) -> String {
    let Some((line, names)) = named_paths(brief) else {
        return brief.to_owned();
    };
    let plugin = names[0].1;
    names.iter().fold(
        brief.replacen(&format!("\n{line}\n"), "", 1),
        |text, (name, path)| text.replace(name, &path.replace("<plugin>", plugin)),
    )
}

fn is_switched_on(value: Option<&std::ffi::OsStr>) -> bool {
    value.is_some_and(|value| value == "1")
}

/// Make the receipt at `path` one that isn't there and can't be written, until it is
/// removed.
fn no_receipt(path: &Path) {
    std::os::unix::fs::symlink("gone/receipt", path).expect("no receipt");
}

#[cfg(test)]
mod golden_switch_tests {
    use super::is_switched_on;
    use std::ffi::OsStr;

    #[test]
    fn only_a_one_writes_the_golden_briefs() {
        for (value, on) in [
            (Some("1"), true),
            (Some("0"), false),
            (Some(""), false),
            (None, false),
        ] {
            assert_eq!(is_switched_on(value.map(OsStr::new)), on, "{value:?}");
        }
    }
}

#[cfg(test)]
mod protocol_tests {
    use super::super::{
        Run,
        looping::{read_template, session_template},
    };
    use std::{fs, path::Path};

    #[test]
    fn protocol_two_needs_its_own_session_brief() {
        let root = tempfile::tempdir().expect("tmp");
        let references = root.path().join("skills/implement-epic/references");
        // Version 58's session brief is no session brief of this larch.
        fs::create_dir_all(references.join("v2")).expect("v2");
        fs::write(references.join("session.md"), "Session {{session}}.\n").expect("v1");
        assert_eq!(
            session_template(root.path(), 2),
            Err("protocol 2 has no session brief in this larch".to_owned())
        );
        fs::write(references.join("v2/session.md"), "Session {{session}}.\n").expect("brief");
        assert_eq!(
            session_template(root.path(), 2),
            Ok(references.join("v2/session.md"))
        );
    }

    #[test]
    fn the_session_brief_gets_the_plugin_root_filled_in() {
        let temp = tempfile::tempdir().expect("tmp");
        let template = temp.path().join("session.md");
        fs::write(
            &template,
            "Session {{session}}: `\"${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh\" implement-epic loop-end`.\n",
        )
        .expect("template");
        assert_eq!(
            read_template(&template, Path::new("/tmp/x/larch/59.0.0"))
                .map(|text| super::expanded(&text)),
            Ok("Session {{session}}: `\"/tmp/x/larch/59.0.0/scripts/larch.sh\" implement-epic loop-end`.\n".to_owned())
        );
        let refused = read_template(&template, Path::new("/tmp/x\"y")).expect_err("refused");
        assert!(refused.contains("/tmp/x\"y"), "{refused}");
    }

    #[test]
    fn a_run_without_a_protocol_file_is_refused() {
        let temp = tempfile::tempdir().expect("tmp");
        let run = Run {
            dir: temp.path().to_path_buf(),
        };
        assert!(run.protocol().is_err_and(|why| why.contains("is missing")));
        run.write("protocol", "2\n").expect("write");
        assert_eq!(run.protocol(), Ok(2));
        run.write("protocol", "9\n").expect("write");
        assert!(run.protocol().is_err());
    }
}
