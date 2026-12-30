//! The installation a run keeps (#9735), on both fake forges: `loop-start`
//! pins it, a changed one is refused before a session is issued, another one
//! gives way to the original, and a run with no pin gets one only from its
//! release records.
#[cfg(test)]
mod kept_installation_tests {
    use super::super::{World, left_jobs::left_jobs_tests::leave, names, panel};
    use crate::implement_commands::fail_writes_from;
    use crate::implement_epic_commands::{
        ImplementEpicCommand, LoopEndArgs, LoopHoldArgs, Run, allowance,
        binding::{Pace, normalize_epic, set_test_checkout, with_forge},
        bindings::{set_test_env, set_test_var},
        dispatch,
        installation::{Side, set_test_executable, set_test_released},
        ledger::{ledger, v2_loop_dir},
        locks::release_loop,
        looping::{LoopPlace, Stops, epic_locks, start_loop},
        migrating,
        moving::{self, Ran},
        origins::typed_here,
        rule::write_rule,
        version::{Release, set_test_release},
    };
    use crate::patch_commands::tests::patch_commands_tests::{Built, use_with};
    use clap::Parser;
    use larch_core::implement_epic::{
        blocks::{self, DurableState},
        cost::AGENTS_HEADER,
        forge::{Comment, ForgeKind},
        installation::{INSTALLATION_FILE, Installation},
        table::{StateTable, Step, StepKind, StepState},
    };
    use sha2::{Digest, Sha256};
    use std::{
        collections::BTreeMap,
        fs,
        os::unix::fs::PermissionsExt as _,
        path::{Path, PathBuf},
        rc::Rc,
    };

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];
    const BRIEF: &str = "skills/implement-epic/references/v2/session.md";
    const PRICES: &str = "skills/implement-epic/prices.tsv";

    const CONTINUATION: &str =
        "#### Where the run stands\nx\n#### First\nx\n#### Instructions\nx\n";

    struct NoStops;

    impl Stops for NoStops {
        fn watch(&self) -> Result<(), String> {
            Ok(())
        }

        fn stopped(&self) -> bool {
            false
        }
    }

    /// A world whose loop starts from an installation in a plugin cache.
    struct Kept {
        world: World,
        root: PathBuf,
        /// `--scratch` of its loops.
        scratch: PathBuf,
        epic: &'static str,
        /// Whether its starts are given `--asap`.
        asap: std::cell::Cell<bool>,
    }

    impl Kept {
        fn new(kind: ForgeKind) -> Self {
            let n = names(kind);
            let world = World::new(kind, n.epic);
            world.forge.add_project(n.app);
            world.forge.add_issue(n.epic, "[EPIC] Ship it", "Plan.\n");
            let scratch = fs::canonicalize(world.scratch()).expect("scratch");
            let state = scratch.display().to_string();
            for name in ["XDG_STATE_HOME", "TMPDIR"] {
                set_test_var(name, &state);
            }
            set_test_release(Some(Release {
                projection: Some("1".repeat(40)),
                source: Some("2".repeat(40)),
            }));
            let root = install(&scratch, "60.0.0", "old build");
            let kept = Self {
                world,
                root,
                scratch,
                epic: n.epic,
                asap: std::cell::Cell::new(false),
            };
            Self::run_from(&kept.root);
            kept
        }

        /// Later verbs run from the installation at `root`.
        fn run_from(root: &Path) {
            set_test_executable(&root.join("bin/larch"));
            set_test_var("CLAUDE_PLUGIN_ROOT", &root.display().to_string());
        }

        fn start(&self, root: &Path) -> Result<Vec<String>, String> {
            self.start_with(root, None, None)
        }

        fn start_with(
            &self,
            root: &Path,
            given: Option<&Path>,
            limit: Option<&str>,
        ) -> Result<Vec<String>, String> {
            self.start_by(root, given, limit, &NoStops)
        }

        fn start_by(
            &self,
            root: &Path,
            given: Option<&Path>,
            limit: Option<&str>,
            stops: &dyn Stops,
        ) -> Result<Vec<String>, String> {
            Self::run_from(root);
            let scratch = &self.scratch;
            let pid = std::process::id().to_string();
            start_loop(
                &LoopPlace {
                    scratch,
                    epic: self.epic,
                    root,
                    workdir: scratch,
                    limit,
                    asap: self.asap.get(),
                    debugged: false,
                },
                given,
                &|| Ok(scratch.join("driver.jsonl")),
                &|name: &str| (name == "LARCH_IMPLEMENT_EPIC_LOOP_PID").then(|| pid.clone()),
                &Pace::fake(0),
                stops,
                &|| Ok(panel(&[])),
            )
        }

        fn refused(&self, root: &Path) -> String {
            let sessions = self.sessions();
            let why = self.start(root).expect_err("a refusal");
            assert_eq!(self.sessions(), sessions, "no session is issued");
            assert!(why.contains(self.epic), "{why}");
            why
        }

        fn dir(&self) -> PathBuf {
            v2_loop_dir(&self.scratch, "forge.test", self.epic)
        }

        /// The number of the last session, 1 before any.
        fn last(&self) -> usize {
            self.sessions().lines().count().saturating_sub(1).max(1)
        }

        /// The id of the last session.
        fn last_id(&self) -> String {
            let rows = self.sessions();
            let id = rows.lines().last().and_then(|line| line.split('\t').nth(1));
            id.expect("session id").to_owned()
        }

        /// The run directory of the last session, holding the loop's pin, and its
        /// continuation file.
        fn run(&self, name: &str) -> PathBuf {
            let run = self.dir().with_file_name(name);
            let id = fs::read_to_string(self.dir().join("loop")).expect("loop id");
            let pairs = format!(
                "epic\t{}\nsession\t{}\nid\t{}\nloop\t{}\nloop_id\t{}\nstarted\t2026-01-01T00:00:00Z\n",
                self.epic,
                self.last(),
                self.last_id(),
                self.dir().display(),
                id.trim()
            );
            for (path, text) in [
                ("epic", format!("{}\n", self.epic)),
                ("protocol", "2\n".to_owned()),
                ("state.tsv", String::new()),
                ("run.tsv", pairs),
                ("continue.md", CONTINUATION.to_owned()),
                ("notes/later/continue.md", CONTINUATION.to_owned()),
            ] {
                put(&run, path, &text);
            }
            if self.dir().join(INSTALLATION_FILE).exists() {
                fs::copy(
                    self.dir().join(INSTALLATION_FILE),
                    run.join(INSTALLATION_FILE),
                )
                .expect("copy");
            }
            run
        }

        /// Hand back the last session from `run` with `verdict`, and end it.
        fn hand_back(&self, run: &Path, verdict: &str) {
            let text = format!(
                "session: {1}\nverdict: {verdict}\nrun: {0}\ncontinuation: {0}/continue.md\nsummary: none\nwhy: a reason\n",
                run.display(),
                self.last()
            );
            put(&self.dir(), &format!("session-{}.md", self.last()), &text);
            self.ended(verdict);
            // `loop-end` keeps the continuation handed back.
            let file = run.join("continue.md").display().to_string();
            let rows = self.sessions().replace("\tepic\t", &format!("\t{file}\t"));
            put(&self.dir(), "sessions.tsv", &rows);
        }

        fn sessions(&self) -> String {
            fs::read_to_string(self.dir().join("sessions.tsv")).unwrap_or_default()
        }

        /// The last session's ledger line ends with `verdict`.
        fn ended(&self, verdict: &str) {
            let text = self.sessions();
            let text = text.trim_end().strip_suffix("\t-\t-").expect("a live line");
            fs::write(
                self.dir().join("sessions.tsv"),
                format!("{text}\t{verdict}\tover\n"),
            )
            .expect("ledger");
        }

        /// The session's costs comment names `skill`, by a trusted author or not.
        fn costs(&self, skill: &str, trusted: bool) {
            let id = self.last_id();
            let body = format!(
                "<!-- implement-epic:costs:{id} -->\n```text\ntable agents\n{AGENTS_HEADER}\n\n{skill}\n```\n"
            );
            let mut state = self.world.forge.state();
            let issue = state.issues.get_mut(self.epic).expect("epic");
            let comment = Comment {
                id: "1".to_owned(),
                author: if trusted { "run-bot" } else { "stranger" }.to_owned(),
                author_id: "7".to_owned(),
                trusted,
                body,
                created_at: String::new(),
                system: false,
            };
            issue.comments.push(comment);
            drop(state);
        }
    }

    /// An installation of `version` in the plugin cache under `scratch`.
    fn install(scratch: &Path, version: &str, build: &str) -> PathBuf {
        let root = scratch.join("cache").join(version);
        for (path, text) in [
            (BRIEF, "Session {{session}}.\n".to_owned()),
            ("scripts/larch.sh", "x\n".to_owned()),
            (PRICES, "defaults\n".to_owned()),
            ("bin/larch", build.to_owned()),
            (
                ".claude-plugin/plugin.json",
                format!("{{\"name\": \"larch\", \"version\": \"{version}\"}}\n"),
            ),
        ] {
            put(&root, path, &text);
        }
        for path in ["scripts/larch.sh", "bin/larch"] {
            let mode = fs::Permissions::from_mode(0o755);
            fs::set_permissions(root.join(path), mode).expect("mode");
        }
        root
    }

    fn put(root: &Path, path: &str, text: &str) {
        let path = root.join(path);
        fs::create_dir_all(path.parent().expect("parent")).expect("dir");
        fs::write(path, text).expect("file");
    }

    /// One command line of `implement-epic`.
    #[derive(Parser)]
    struct Line {
        #[command(subcommand)]
        verb: ImplementEpicCommand,
    }

    /// Dispatch one verb, which is refused: why.
    fn why(argv: &[&str]) -> String {
        let line = std::iter::once("implement-epic").chain(argv.iter().copied());
        dispatch(Line::try_parse_from(line).expect("a verb").verb).expect_err("refused")
    }

    fn is_session(printed: &[String], n: u32) -> bool {
        printed.contains(&format!("session\t{n}"))
    }

    #[test]
    fn a_change_at_the_same_path_is_refused_until_it_is_restored() {
        for kind in KINDS {
            let kept = Kept::new(kind);
            assert!(is_session(&kept.start(&kept.root).expect("first"), 1));
            for (path, was) in [
                ("bin/larch", "old build"),
                (BRIEF, "Session {{session}}.\n"),
            ] {
                put(&kept.root, path, "changed");
                let why = kept.refused(&kept.root);
                let named = if path == BRIEF { BRIEF } else { "executable" };
                assert!(why.contains(&format!("(changed: {named})")), "{why}");
                assert!(
                    why.contains("larch 60.0.0 (projection 111111111111"),
                    "{why}"
                );
                assert!(why.contains("claude --plugin-dir"), "{why}");
                put(&kept.root, path, was);
            }
            assert!(is_session(&kept.start(&kept.root).expect("restored"), 2));
        }
    }

    #[test]
    fn saved_settings_stand_for_their_defaults_file_alone() {
        let kept = Kept::new(ForgeKind::GitHub);
        kept.start(&kept.root).expect("first");
        put(&kept.root, PRICES, "newer defaults\n");
        assert!(kept.refused(&kept.root).contains(PRICES));
        let pin = kept.dir().join(INSTALLATION_FILE);
        let sha = larch_core::hex_lower(&Sha256::digest("defaults\n"));
        let row = format!("saved\t{sha}\t{PRICES}\tprices-saved.tsv\n");
        fs::write(&pin, fs::read_to_string(&pin).expect("pin") + &row).expect("pin");
        let why = kept.refused(&kept.root);
        assert!(why.contains("missing or changed"), "{why}");
        put(&kept.dir(), "prices-saved.tsv", "defaults\n");
        kept.start(&kept.root).expect("the snapshot stands");
        fs::remove_file(kept.root.join(PRICES)).expect("no defaults file");
        kept.start(&kept.root).expect("no defaults file is needed");
        put(&kept.root, BRIEF, "changed");
        assert!(kept.refused(&kept.root).contains(BRIEF));
    }

    #[test]
    fn an_upgrade_beside_it_gives_way_to_the_original() {
        for kind in KINDS {
            let kept = Kept::new(kind);
            kept.start(&kept.root).expect("first");
            let sessions = kept.sessions();
            let cache = kept.root.parent().and_then(Path::parent).expect("cache");
            let new = install(cache, "61.0.0", "new build");
            let root = kept.root.display();
            assert_eq!(
                kept.start(&new).expect("the original"),
                [format!(
                    "installation\t{root}\t{root}/skills/implement-epic/SKILL.md"
                )]
            );
            assert_eq!(kept.sessions(), sessions);
            let end = || {
                ImplementEpicCommand::LoopEnd(LoopEndArgs {
                    dir: kept.dir(),
                    cancel: false,
                })
            };
            assert_eq!(
                dispatch(end()).expect_err("handed over"),
                format!("handed over to {root}")
            );
            put(&kept.root, "bin/larch", "another build");
            let why = kept.refused(&new);
            assert!(why.contains("needs larch 60.0.0"), "{why}");
            assert!(why.contains("found larch 61.0.0"), "{why}");
            assert!(
                why.contains("the required one has changed: executable"),
                "{why}"
            );
            fs::remove_dir_all(&kept.root).expect("uninstall");
            let why = dispatch(end()).expect_err("gone");
            assert!(why.contains("no longer installed"), "{why}");
            // What reaches a session by the loop is held to the pin too.
            let looped = kept.dir().display().to_string();
            for verb in [
                &["loop-word", "--words", "Go."][..],
                &["loop-report", "--agent", "a", "--report", "Over."],
            ] {
                let why = self::why(&[verb, &["--loop", &looped]].concat());
                assert!(why.contains("no longer installed"), "{why}");
            }
            // Withdrawing an authority works with any larch.
            let typed = serde_json::json!({
                "type": "user",
                "uuid": "u1",
                "origin": {"kind": "human"},
                "message": {"content": "Hold."},
            });
            let transcript = kept.world.claude_session("driver");
            fs::write(transcript, format!("{typed}\n")).expect("transcript");
            let hold = ImplementEpicCommand::LoopHold(LoopHoldArgs {
                dir: kept.dir(),
                words: "Hold.".to_owned(),
            });
            assert_eq!(dispatch(hold).expect("hold").lines, ["ended none"]);
            for verdict in ["tripwire", "done"] {
                kept.ended(verdict);
                if verdict == "tripwire" {
                    kept.refused(&new);
                    fs::write(kept.dir().join("sessions.tsv"), &sessions).expect("ledger");
                }
            }
            // The run is done: a fresh one uses the upgrade.
            let printed = kept.start(&new).expect("a fresh run");
            assert!(printed.contains(&"skill\t61.0.0".to_owned()), "{printed:?}");
        }
    }

    #[test]
    fn an_installation_elsewhere_is_never_run() {
        let kept = Kept::new(ForgeKind::GitHub);
        kept.start(&kept.root).expect("first");
        let other = install(&kept.root.join("other"), "61.0.0", "new build");
        assert!(kept.refused(&other).contains("installed at another place"));
    }

    #[test]
    fn a_run_with_no_pin_gets_one_only_from_its_release_records() {
        let ours = format!("skill 60.0.0 {} {}", "1".repeat(40), "2".repeat(40));
        for kind in KINDS {
            for (skill, trusted, missing) in [
                (ours.as_str(), true, None),
                (ours.as_str(), false, Some("no trusted costs comment")),
                ("", true, Some("it names no larch")),
                ("skill 60.0.0 x", true, Some("is no line of one")),
                (
                    &format!("{ours}\n{}", ours.replace("1111", "3333")),
                    true,
                    Some("names its larch twice"),
                ),
                ("skill 60.0.0 - -", true, Some("no released build")),
                (
                    &ours.replace("1111", "3333"),
                    true,
                    Some("name another release"),
                ),
                (
                    &ours.replace("60.0.0", "59.0.0"),
                    true,
                    Some("more than one larch"),
                ),
            ] {
                let kept = Kept::new(kind);
                kept.start(&kept.root).expect("first");
                kept.costs(skill, trusted);
                let pin = kept.dir().join(INSTALLATION_FILE);
                fs::remove_file(&pin).expect("an earlier larch's loop");
                let end = ImplementEpicCommand::LoopEnd(LoopEndArgs {
                    dir: kept.dir(),
                    cancel: false,
                });
                let why = dispatch(end).expect_err("no pin");
                assert!(why.contains("only `loop-start` can establish"), "{why}");
                let Some(missing) = missing else {
                    let printed = kept.start(&kept.root).expect("established");
                    assert!(is_session(&printed, 2));
                    assert!(pin.is_file());
                    continue;
                };
                // A lift's restoration that is still owed comes first.
                let state = kept.world.scratch().join("larch-implement-epic-approvals");
                put(&state, "forge.test_7.20260101T000000Z.4242.json", "{");
                let why = kept.refused(&kept.root);
                assert!(why.contains(missing), "{why}");
                assert!(why.contains("Last recorded: larch"), "{why}");
                assert!(why.contains("approvals restore`"), "{why}");
                assert!(!pin.exists());
                assert!(
                    state
                        .join("forge.test_7.20260101T000000Z.4242.json")
                        .is_file()
                );
            }
        }
    }

    #[test]
    fn a_pin_that_cannot_be_read_is_not_a_missing_one() {
        let kept = Kept::new(ForgeKind::GitHub);
        kept.start(&kept.root).expect("first");
        let pin = kept.dir().join(INSTALLATION_FILE);
        let root = kept.root.display().to_string();
        let text = fs::read_to_string(&pin).expect("pin");
        let broken = text.replace("executable\t", "executable\tx");
        fs::write(&pin, &broken).expect("pin");
        let state = kept.world.scratch().join("larch-implement-epic-approvals");
        put(&state, "forge.test_7.20260101T000000Z.4242.json", "{");
        let dir = kept.dir().display().to_string();
        for why in [kept.refused(&kept.root), why(&["loop-end", "--loop", &dir])] {
            assert!(why.contains("cannot be verified"), "{why}");
            assert!(
                why.contains(&format!("records, larch 60.0.0 at {root}")),
                "{why}"
            );
            assert!(!why.contains("${CLAUDE_PLUGIN_ROOT}"), "{why}");
            let first = why
                .find(&format!(
                    "`CLAUDE_PLUGIN_ROOT=\"{root}\" env -u LARCH_BINARY \"{root}/scripts/larch.sh\" implement-epic approvals restore`"
                ))
                .expect("the restoration");
            let then = why.find("claude --plugin-dir").expect("the resume command");
            assert!(first < then, "{why}");
            assert!(
                why.contains(&format!("`/implement-epic {}`", kept.epic)),
                "{why}"
            );
        }
        assert_eq!(fs::read_to_string(&pin).expect("pin"), broken, "kept");
        // An installation that can't be read is refused the same way.
        fs::write(&pin, text).expect("pin");
        fs::remove_file(kept.root.join("bin/larch")).expect("no executable");
        let why = kept.refused(&kept.root);
        assert!(why.contains("it cannot be read"), "{why}");
        assert!(why.contains("needs larch 60.0.0"), "{why}");
        assert!(
            why.contains("`implement-epic approvals restore` with any larch"),
            "{why}"
        );
        // One beside it that can is named.
        let cache = kept.root.parent().and_then(Path::parent).expect("cache");
        let new = install(cache, "61.0.0", "new build");
        let named = format!("CLAUDE_PLUGIN_ROOT=\"{}\" env", new.display());
        assert!(kept.refused(&kept.root).contains(&named));
        set_test_env(Some(BTreeMap::new()));
    }

    #[test]
    fn a_new_run_says_which_installation_it_took() {
        let kept = Kept::new(ForgeKind::GitHub);
        let line = format!("pinned\t60.0.0\t{}", kept.root.display());
        assert!(kept.start(&kept.root).expect("first").contains(&line));
        let next = kept.start(&kept.root).expect("second");
        assert!(
            !next.iter().any(|line| line.starts_with("pinned")),
            "{next:?}"
        );
        // A scratch directory that lost the loop of an epic at work.
        let kept = Kept::new(ForgeKind::GitHub);
        let state = blocks::render_state_written(&DurableState::default(), 2, "59.0.0");
        let body = blocks::write_block("Plan.\n", "state", Some(&state)).expect("body");
        kept.world
            .forge
            .state()
            .issues
            .get_mut(kept.epic)
            .expect("epic")
            .body = body;
        let printed = kept.start(&kept.root).expect("first");
        assert!(
            printed.contains(&format!(
                "pinned\t60.0.0\t{}\tthe epic was last written by larch 59.0.0, and this scratch directory has no record of that run",
                kept.root.display()
            )),
            "{printed:?}"
        );
    }

    #[test]
    fn a_link_among_the_installed_files_is_refused() {
        let kept = Kept::new(ForgeKind::GitHub);
        let outside = kept.world.scratch().join("outside");
        put(&outside, "x.md", "text\n");
        for link in ["skills/implement-epic/references/v2/x.md", "agents"] {
            let link = kept.root.join(link);
            std::os::unix::fs::symlink(&outside, &link).expect("link");
            let why = kept.start(&kept.root).expect_err("a link");
            assert!(why.contains("is a symbolic link"), "{why}");
            assert!(why.contains(kept.epic), "{why}");
            assert_eq!(kept.sessions(), "", "nothing started");
            fs::remove_file(link).expect("unlink");
        }
        kept.start(&kept.root).expect("plain files");
    }

    #[test]
    fn a_loop_that_lost_its_ledger_keeps_its_pin() {
        let kept = Kept::new(ForgeKind::GitHub);
        kept.start(&kept.root).expect("first");
        let ledger = kept.dir().join("sessions.tsv");
        let pin = kept.dir().join(INSTALLATION_FILE);
        let was = fs::read_to_string(&pin).expect("pin");
        let rows = kept.sessions();
        let new = install(
            kept.root.parent().and_then(Path::parent).expect("cache"),
            "61.0.0",
            "new build",
        );
        fs::remove_file(&ledger).expect("lost");
        let refused = |what: &str| {
            let why = kept.start(&new).expect_err(what);
            assert!(why.contains("needs larch 60.0.0"), "{what}: {why}");
            assert!(why.contains("sessions.tsv"), "{what}: {why}");
            assert_eq!(fs::read_to_string(&pin).expect("pin"), was, "{what}");
        };
        refused("missing");
        fs::write(&ledger, "").expect("empty");
        refused("empty");
        fs::write(&ledger, "x\n").expect("malformed");
        refused("malformed");
        fs::remove_file(&ledger).expect("file");
        fs::create_dir(&ledger).expect("unreadable");
        refused("unreadable");
        fs::remove_dir(&ledger).expect("dir");
        fs::write(&ledger, rows).expect("restored");
        assert!(is_session(&kept.start(&kept.root).expect("goes on"), 2));
    }

    #[test]
    fn a_continuation_keeps_its_runs_installation_at_any_depth() {
        let kept = Kept::new(ForgeKind::GitHub);
        kept.start(&kept.root).expect("first");
        let run = kept.run("one");
        kept.hand_back(&run, "limit");
        let new = install(
            kept.root.parent().and_then(Path::parent).expect("cache"),
            "61.0.0",
            "new build",
        );
        let there = format!(
            "installation\t{0}\t{0}/skills/implement-epic/SKILL.md",
            kept.root.display()
        );
        for file in ["continue.md", "notes/later/continue.md"] {
            let printed = kept.start_with(&new, Some(&run.join(file)), None);
            assert_eq!(
                printed.expect("the original"),
                std::slice::from_ref(&there),
                "{file}"
            );
        }
        // The run's copy alone, which `loop-start` never wrote, is refused.
        let pin = run.join(INSTALLATION_FILE);
        let text = fs::read_to_string(&pin).expect("pin");
        let own = larch_core::hex_lower(&Sha256::digest("old build"));
        let forged = larch_core::hex_lower(&Sha256::digest("forged"));
        fs::write(&pin, text.replace(&own, &forged)).expect("forged");
        put(&kept.root, "bin/larch", "forged");
        let why = kept
            .start_with(&new, Some(&run.join("continue.md")), None)
            .expect_err("forged");
        assert!(
            why.contains("no record that `loop-start` wrote it"),
            "{why}"
        );
        // A run of another epic, or one that is a run no more, establishes
        // nothing, for a loop that goes on too.
        fs::write(&pin, &text).expect("pin");
        put(&kept.root, "bin/larch", "old build");
        let ledger = kept.sessions();
        for verdict in ["limit", "tripwire"] {
            let rows = ledger.replace("\tlimit\t", &format!("\t{verdict}\t"));
            put(&kept.dir(), "sessions.tsv", &rows);
            let refused = |missing: &str| {
                let why = kept
                    .start_with(&kept.root, Some(&run.join("notes/later/continue.md")), None)
                    .expect_err("no origin");
                assert!(why.contains(missing), "{verdict}: {why}");
            };
            put(&run, "epic", "other/app#9\n");
            refused("is other/app#9's");
            put(&run, "epic", &format!("{}\n", kept.epic));
            let pairs = fs::read_to_string(run.join("run.tsv")).expect("run.tsv");
            put(&run, "run.tsv", "epic\tother/app#9\n");
            refused("names no run of");
            put(&run, "run.tsv", &pairs);
            fs::remove_file(run.join("epic")).expect("no run");
            refused("left no record");
            put(&run, "epic", &format!("{}\n", kept.epic));
        }
    }

    #[test]
    fn an_earlier_release_beside_the_upgrade_gets_the_pin() {
        let (projection, source) = ("1".repeat(40), "2".repeat(40));
        let build = format!("old build {projection} {source}");
        for kind in KINDS {
            let kept = Kept::new(kind);
            set_test_released(None);
            put(&kept.root, "bin/larch", &build);
            kept.start(&kept.root).expect("first");
            kept.costs(&format!("skill 60.0.0 {projection} {source}"), true);
            // Larch 60.0.0 keeps neither the pin nor a record of it.
            let pin = kept.dir().join(INSTALLATION_FILE);
            fs::remove_file(&pin).expect("no pin");
            fs::remove_dir_all(
                kept.world
                    .scratch()
                    .join("larch/implement-epic/installations"),
            )
            .expect("no record");
            let cache = kept.root.parent().and_then(Path::parent).expect("cache");
            let new = install(cache, "61.0.0", "new build");
            set_test_release(Some(Release {
                projection: Some("3".repeat(40)),
                source: Some("4".repeat(40)),
            }));
            put(&kept.root, "bin/larch", "another build");
            let why = kept.refused(&new);
            assert!(why.contains("is not that build"), "{why}");
            // The commits alone prove nothing: the published one is needed.
            put(&kept.root, "bin/larch", &format!("patched {build}"));
            let why = kept.refused(&new);
            assert!(why.contains("cannot be verified: there is none"), "{why}");
            set_test_released(Some(build.as_bytes()));
            let why = kept.refused(&new);
            assert!(why.contains("is not the one the release"), "{why}");
            let away = cache.join("away");
            fs::rename(&kept.root, &away).expect("uninstall");
            let why = kept.refused(&new);
            assert!(why.contains("is not installed at"), "{why}");
            fs::rename(&away, &kept.root).expect("install");
            assert!(!pin.exists());
            put(&kept.root, "bin/larch", &build);
            let sessions = kept.sessions();
            let root = kept.root.display();
            let there = [format!(
                "installation\t{root}\t{root}/skills/implement-epic/SKILL.md"
            )];
            assert_eq!(kept.start(&new).expect("established"), there);
            assert!(pin.is_file());
            assert_eq!(kept.sessions(), sessions);
            assert_eq!(kept.start(&new).expect("pinned"), there);
            // A later replacement of it is refused.
            put(&kept.root, "bin/larch", &format!("patched {build}"));
            assert!(kept.refused(&new).contains("has changed: executable"));
        }
    }

    #[test]
    fn contradictory_costs_records_establish_nothing() {
        let kept = Kept::new(ForgeKind::GitHub);
        kept.start(&kept.root).expect("first");
        let ours = format!("skill 60.0.0 {} {}", "1".repeat(40), "2".repeat(40));
        kept.costs(&ours, true);
        kept.costs(&ours.replace("60.0.0", "59.0.0"), true);
        fs::remove_file(kept.dir().join(INSTALLATION_FILE)).expect("no pin");
        let why = kept.refused(&kept.root);
        assert!(why.contains("repeats part 1"), "{why}");
    }

    #[test]
    fn a_verb_needs_the_loops_own_pin() {
        let kept = Kept::new(ForgeKind::GitHub);
        kept.start(&kept.root).expect("first");
        let run = kept.run("one");
        let at = run.display().to_string();
        let show = ["show", "--run", &at];
        let pairs = fs::read_to_string(run.join("run.tsv")).expect("run.tsv");
        for text in ["", "epic\tx\n", "loop\t/nowhere\n"] {
            fs::write(run.join("run.tsv"), text).expect("run.tsv");
            let why = why(&show);
            assert!(
                why.contains("no intact record names the run's loop"),
                "{why}"
            );
        }
        fs::remove_file(run.join("run.tsv")).expect("run.tsv");
        assert!(why(&show).contains("no intact record"));
        fs::write(run.join("run.tsv"), &pairs).expect("run.tsv");
        // A review's compiled findings are checked by the step directory.
        let step = format!("{at}/steps/s1");
        fs::create_dir_all(&step).expect("step");
        let check = [
            "check-worker",
            "--kind",
            "findings",
            "--dir",
            &step,
            "--round",
            "1",
        ];
        put(&kept.root, BRIEF, "changed");
        assert!(why(&check).contains(BRIEF));
        put(&kept.root, BRIEF, "Session {{session}}.\n");
        // The run's copy must agree with the loop's.
        let pin = run.join(INSTALLATION_FILE);
        let text = fs::read_to_string(&pin).expect("pin");
        fs::write(&pin, text.replace("version\t60.0.0", "version\t61.0.0")).expect("pin");
        assert!(why(&show).contains("and the run records larch 61.0.0"));
        // Once the loop has begun a later run, larch's record vouches for it.
        fs::write(&pin, &text).expect("pin");
        let loops = kept.dir().join(INSTALLATION_FILE);
        fs::write(&loops, text.replace("version\t60.0.0", "version\t61.0.0")).expect("pin");
        assert!(why(&show).contains("and the run records larch 60.0.0"));
        fs::write(kept.dir().join("loop"), "20270101T000000Z-0000\n").expect("loop");
        let opened = Run::open(&run).expect("run");
        assert_eq!(opened.epic(), kept.epic);
        // That record is of the loop's id and its ledger's session alone.
        for (key, id) in [("id", "none"), ("loop_id", "20270101T000001Z-0000")] {
            let own = pairs
                .lines()
                .find(|line| line.starts_with(&format!("{key}\t")))
                .expect("a pair");
            let other = pairs.replace(own, &format!("{key}\t{id}"));
            fs::write(run.join("run.tsv"), other).expect("run.tsv");
            assert!(why(&show).contains("and the run records larch 60.0.0"));
        }
        fs::write(run.join("run.tsv"), &pairs).expect("run.tsv");
        put(&kept.root, BRIEF, "changed");
        assert!(why(&show).contains("(changed: "));
        fs::remove_file(&loops).expect("no pin");
        assert!(why(&show).contains("the loop's own installation record is missing"));
        let scratch = kept.world.scratch().display().to_string();
        let start = [
            "start-run",
            "--scratch",
            &scratch,
            "--epic",
            kept.epic,
            "--session",
            "1",
            "--protocol",
            "2",
        ];
        assert!(why(&start).contains("no intact record"));
        // A pin is not enough: the loop is the epic's and issued the session.
        fs::write(&loops, &text).expect("pin");
        put(&kept.root, BRIEF, "Session {{session}}.\n");
        let at = kept.dir().display().to_string();
        let id = kept.sessions();
        let id = id.lines().last().and_then(|line| line.split('\t').nth(1));
        let id = id.expect("id");
        let copied = kept.world.scratch().join("copied");
        put(&copied, INSTALLATION_FILE, &text);
        let copied = copied.display().to_string();
        for (looped, epic, id) in [
            (&copied, kept.epic, id),
            (&at, "other/app#9", id),
            (&at, kept.epic, "20270101T000000Z-0000"),
        ] {
            let mut start = start;
            start[4] = epic;
            let start = [start.as_slice(), &["--session-id", id, "--loop", looped]].concat();
            assert!(why(&start).contains("no intact record"), "{start:?}");
        }
    }

    #[test]
    fn a_run_starts_only_for_the_loops_pending_session() {
        let kept = Kept::new(ForgeKind::GitHub);
        let id = |printed: &[String]| {
            let line = printed.iter().find_map(|line| line.strip_prefix("id\t"));
            line.expect("id").to_owned()
        };
        let [scratch, at] = [kept.world.scratch().to_owned(), kept.dir()];
        let [scratch, at] = [scratch, at].map(|path| path.display().to_string());
        let projects = kept.world.scratch().join("home/.claude/projects/x");
        put(&projects, "driver.jsonl", "{}\n");
        let transcript = projects.join("driver.jsonl").display().to_string();
        let start = |n: &str, id: &str| {
            let argv = [
                "implement-epic",
                "start-run",
                "--scratch",
                &scratch,
                "--epic",
                kept.epic,
                "--session",
                n,
                "--protocol",
                "2",
                "--session-id",
                id,
                "--loop",
                &at,
                "--transcript",
                &transcript,
            ];
            dispatch(Line::try_parse_from(argv).expect("a verb").verb).map(|done| done.lines)
        };
        let refused = |n: &str, id: &str| {
            let why = start(n, id).expect_err("refused");
            assert!(why.contains("no intact record"), "{why}");
        };
        let first = id(&kept.start(&kept.root).expect("first"));
        kept.ended("done");
        refused("1", &first);
        // The directory begins another loop.
        let second = id(&kept.start(&kept.root).expect("a new loop"));
        refused("1", &first);
        let own = fs::read_to_string(kept.dir().join("loop")).expect("loop");
        put(&kept.dir(), "loop", &format!("{first}\n"));
        refused("2", &second);
        put(&kept.dir(), "loop", &own);
        start("2", &second).expect("the pending session");
    }

    #[test]
    fn a_failed_record_of_the_loop_id_issues_no_session() {
        /// Makes the record unwritable once the session's brief is there.
        struct Spoils(PathBuf, PathBuf);

        impl Stops for Spoils {
            fn watch(&self) -> Result<(), String> {
                Ok(())
            }

            fn stopped(&self) -> bool {
                if self.0.exists() {
                    fs::remove_file(&self.1).expect("record");
                    fs::create_dir(&self.1).expect("unwritable");
                }
                false
            }
        }

        let kept = Kept::new(ForgeKind::GitHub);
        kept.start(&kept.root).expect("first");
        kept.ended("next");
        put(&kept.dir(), "answers.md", "## q1\ngo\n");
        let before = kept.sessions();
        let record = kept
            .world
            .scratch()
            .join("larch/implement-epic/installations")
            .join(larch_core::hex_lower(&Sha256::digest(kept.epic)));
        let brief = kept.dir().join("session-2-brief.md");
        let spoils = Spoils(brief.clone(), record.clone());
        let why = kept
            .start_by(&kept.root, None, None, &spoils)
            .expect_err("no record");
        assert!(why.contains(&record.display().to_string()), "{why}");
        assert_eq!(kept.sessions(), before, "no session is issued");
        let answers = fs::read_to_string(kept.dir().join("answers.md")).expect("answers");
        assert_eq!(answers, "## q1\ngo\n");
        assert!(!brief.exists());
        fs::remove_dir(&record).expect("record");
        assert!(is_session(&kept.start(&kept.root).expect("again"), 2));
    }

    #[test]
    fn a_brief_is_filled_from_the_runs_own_installation() {
        let kept = Kept::new(ForgeKind::GitHub);
        kept.start(&kept.root).expect("first");
        let run = kept.run("one").display().to_string();
        let cache = kept.root.parent().and_then(Path::parent).expect("cache");
        let new = install(cache, "61.0.0", "new build");
        for (role, file) in [("owner", "owner.md"), ("review", "review.md")] {
            let template = |root: &Path| {
                let path = root.join("skills/implement-epic/references/v2").join(file);
                path.display().to_string()
            };
            let brief = |template: &str| {
                why(&[
                    "brief",
                    "--run",
                    &run,
                    "--step",
                    "s1",
                    "--role",
                    role,
                    "--template",
                    template,
                ])
            };
            for running in [&kept.root, &new] {
                Kept::run_from(running);
                let why = brief(&template(&new));
                assert!(why.contains("is of the installation at"), "{why}");
                assert!(why.contains(&kept.root.display().to_string()), "{why}");
            }
            let handed = brief(&template(&kept.root));
            assert_eq!(handed, format!("handed over to {}", kept.root.display()));
        }
    }

    #[test]
    fn the_resume_command_keeps_what_the_run_still_owes() {
        for kind in KINDS {
            let kept = Kept::new(kind);
            kept.start_with(&kept.root, None, Some("3")).expect("first");
            let run = kept.run("one");
            let limit = fs::read_to_string(kept.dir().join("limit")).expect("limit");
            let pairs = fs::read_to_string(run.join("run.tsv")).expect("run.tsv");
            let pairs = format!("{pairs}limit\t{}\nagent\tsession 1\n", limit.trim());
            fs::write(run.join("run.tsv"), pairs).expect("run.tsv");
            fs::write(run.join("counted"), "s1\n").expect("counted");
            fs::write(run.join("limit"), &limit).expect("limit");
            put(&kept.root, BRIEF, "changed");
            // The session is not concluded.
            let why = kept.refused(&kept.root);
            let end = format!(
                "implement-epic loop-end --loop \"{}\"",
                kept.dir().display()
            );
            assert!(why.contains(&end), "{why}");
            assert!(why.contains("session 1 is not concluded"), "{why}");
            assert!(
                why.contains(&format!(
                    "`resume` line; after an `exhausted` or `unknown` line going on takes a new `--limit <n>` from the operator, and only when it prints none of the three, `/implement-epic {}`",
                    kept.epic
                )),
                "{why}"
            );
            // It stopped, its continuation never on the epic: both are kept.
            kept.hand_back(&run, "tripwire");
            let why = kept.refused(&kept.root);
            let file = run.join("continue.md");
            let resume = format!(
                "`/implement-epic {} {} --limit 2`",
                kept.epic,
                file.display()
            );
            assert!(why.contains(&resume), "{why}");
            assert!(!why.contains("loop-end"), "{why}");
            kept.asap.set(true);
            let urgent = kept.refused(&kept.root);
            assert!(
                urgent.contains(&resume.replace("--limit 2", "--limit 2 --asap")),
                "{urgent}"
            );
            kept.asap.set(false);
            let given = kept
                .start_with(&kept.root, Some(&file), Some("5"))
                .expect_err("refused");
            assert!(
                given.contains(&resume.replace("--limit 2", "--limit 5")),
                "{given}"
            );
            // One alone keeps the other.
            let other = run.join("notes/later/continue.md");
            for (file, limit, tail) in [
                (Some(&other), None, format!("{} --limit 2", other.display())),
                (None, Some("5"), format!("{} --limit 5", file.display())),
            ] {
                let why = kept
                    .start_with(&kept.root, file.map(PathBuf::as_path), limit)
                    .expect_err("refused");
                let resume = format!("`/implement-epic {} {tail}`", kept.epic);
                assert!(why.contains(&resume), "{why}");
            }
        }
    }

    /// Session 1 stopped `blocked`, its continuation on the epic: its run.
    fn stopped(kept: &Kept, limit: Option<&str>) -> PathBuf {
        kept.start_with(&kept.root, None, limit).expect("first");
        stop(kept, "one")
    }

    /// The last session stops `blocked`, its continuation on the epic: its run
    /// `name`.
    fn stop(kept: &Kept, name: &str) -> PathBuf {
        // The session agent, which ended, under Claude Code's own directory.
        let scratch = fs::canonicalize(kept.world.scratch()).expect("scratch");
        let project = scratch.join("home/.claude/projects/p");
        put(&project, "driver.jsonl", "{}\n");
        let entry = "{\"timestamp\": \"2026-01-01T00:00:00Z\"}\n";
        put(&project, "driver/subagents/agent-a.jsonl", entry);
        let meta = format!(
            "{{\"description\": \"session {}\", \"finished\": true}}",
            kept.last()
        );
        put(&project, "driver/subagents/agent-a.meta.json", &meta);
        bind(&scratch, &kept.last_id(), &project.join("driver.jsonl"));
        // `loop-end` let go of the loop's lock.
        let locks = epic_locks(kept.epic, &scratch, &|_| None).expect("locks");
        let released = release_loop(&Pace::fake(0), &locks, kept.epic, std::process::id());
        assert_eq!(released, Ok(true));
        let run = kept.run(name);
        kept.hand_back(&run, "blocked");
        let state = DurableState::default();
        let body =
            blocks::write_block("Plan.\n", "continuation", Some(CONTINUATION)).expect("block");
        let body = blocks::write_block(&body, "state", Some(&blocks::render_state_for(&state, 2)))
            .expect("state");
        put(&run, "epic.md", &body);
        kept.world
            .forge
            .state()
            .issues
            .get_mut(kept.epic)
            .expect("epic")
            .body = body;
        run
    }

    /// The binding of the session `key` names `transcript`.
    fn bind(scratch: &Path, key: &str, transcript: &Path) {
        let binding = scratch.join("larch/implement-epic/bindings").join(key);
        let text = fs::read_to_string(&binding).expect("binding");
        let lines: Vec<String> = text
            .lines()
            .map(|line| match line.split_once('\t') {
                Some(("transcript", _)) => format!("transcript\t{}", transcript.display()),
                _ => line.to_owned(),
            })
            .collect();
        fs::write(&binding, lines.join("\n") + "\n").expect("binding");
    }

    fn move_to(kept: &Kept, root: &Path) -> Result<Vec<String>, String> {
        let to = Side {
            root: root.to_owned(),
            patch: None,
            pin: None,
        };
        moving::prepare(kept.epic, &to, &|_| Ok(()), &Pace::fake(0))
    }

    /// The way back, as `moving::undo` prepares it from a patched copy.
    fn move_back(kept: &Kept, pin: &str) -> Result<Vec<String>, String> {
        let to = Side {
            root: kept.root.clone(),
            patch: None,
            pin: Some(Installation::parse(pin).expect("pin")),
        };
        moving::prepare(kept.epic, &to, &|_| Ok(()), &Pace::fake(0))
    }

    #[test]
    fn a_stopped_run_moves_once_and_only_its_target_starts_it() {
        for kind in KINDS {
            let kept = Kept::new(kind);
            let private = kept.root.parent().and_then(Path::parent).expect("cache");
            let target = install(&private.join("private"), "60.0.0", "patched build");
            let run = stopped(&kept, None);
            let pin = fs::read_to_string(kept.dir().join(INSTALLATION_FILE)).expect("pin");
            // A place no move names is run by nobody.
            let elsewhere = kept.refused(&target);
            assert!(
                elsewhere.contains("installed at another place"),
                "{elsewhere}"
            );

            let printed = move_to(&kept, &target).expect("prepared");
            assert_eq!(move_to(&kept, &target), Ok(printed), "the same again");
            // The old installation hands the start over, and works no more.
            let there = kept.start(&kept.root).expect("handed over");
            assert!(there[0].starts_with(&format!("installation\t{}", target.display())));
            let run_text = run.display().to_string();
            let refused = why(&["price", "--run", &run_text]);
            assert!(refused.contains("cancel the move"), "{refused}");

            // A cancel puts all of it back, and it can be prepared again.
            moving::undo(kept.epic, &Pace::fake(0)).expect("cancelled");
            let now = fs::read_to_string(kept.dir().join(INSTALLATION_FILE)).expect("pin");
            assert_eq!(now, pin);
            assert!(moving::undo(kept.epic, &Pace::fake(0)).is_err());
            move_to(&kept, &target).expect("prepared again");

            let printed = kept.start(&target).expect("taken");
            assert!(is_session(&printed, 2), "{printed:?}");
            let old = why(&["price", "--run", &run_text]);
            assert!(old.contains("is superseded"), "{old}");
            let file = run.join("continue.md");
            let old = kept.start_with(&target, Some(&file), None);
            assert!(old.expect_err("old").contains("is superseded"));
        }
    }

    #[test]
    fn a_run_that_is_not_quiet_does_not_move() {
        let kept = Kept::new(ForgeKind::GitHub);
        let cache = kept.root.parent().and_then(Path::parent).expect("cache");
        let target = install(&cache.join("private"), "60.0.0", "patched build");
        let run = stopped(&kept, None);
        let refused = |wanted: &str| {
            let why = move_to(&kept, &target).expect_err(wanted);
            assert!(why.contains(wanted), "{why}");
        };
        put(&kept.dir(), "answers.md", "yes\n");
        refused("an answer");
        fs::remove_file(kept.dir().join("answers.md")).expect("answers");
        let rows = kept.sessions();
        put(
            &kept.dir(),
            "sessions.tsv",
            &rows.replace("\tblocked\t", "\ttripwire\t"),
        );
        refused("not concluded `blocked`");
        put(&kept.dir(), "sessions.tsv", &rows);
        put(&run, "epic.md", "");
        put(&run, "continue.md", &format!("{CONTINUATION}more\n"));
        refused("does not hold the continuation");
    }
    /// Do `act` again and again, crashing at each durable write in turn, until
    /// it gets through. After each crash `check` looks at what is left.
    fn crash_each<T>(act: impl Fn() -> Result<T, String>, check: impl Fn()) -> T {
        for writes in 1..60 {
            fail_writes_from(Some(writes));
            let done = act();
            let crashed = fail_writes_from(None);
            match done {
                // What it still wrote then does without.
                Ok(done) => return done,
                Err(why) => assert!(crashed, "{why}"),
            }
            check();
        }
        panic!("it never got through");
    }

    /// Prepare, cancel, take and undo, each cut at every write and repeated. The
    /// writes are the same on both forges.
    #[test]
    fn a_crash_at_any_write_of_a_move_issues_no_second_session() {
        let kept = Kept::new(ForgeKind::GitHub);
        let cache = kept.root.parent().and_then(Path::parent).expect("cache");
        let target = install(&cache.join("private"), "60.0.0", "patched build");
        stopped(&kept, None);
        let pin = || fs::read_to_string(kept.dir().join(INSTALLATION_FILE)).expect("pin");
        let first = pin();
        let rows = kept.sessions();
        let same = || assert_eq!(kept.sessions(), rows);
        crash_each(|| move_to(&kept, &target), same);
        crash_each(|| moving::undo(kept.epic, &Pace::fake(0)), same);
        assert_eq!(pin(), first, "the cancel put it back");

        for (session, from, to) in [(2, &kept.root, &target), (3, &target, &kept.root)] {
            if session == 2 {
                move_to(&kept, to).expect("prepared");
            } else {
                let rows = kept.sessions();
                crash_each(
                    || move_back(&kept, &first),
                    || assert_eq!(kept.sessions(), rows),
                );
            }
            let printed = crash_each(
                || kept.start(to),
                || {
                    assert!(kept.last() <= session, "one session at most");
                    // The other one is never the run's meanwhile.
                    let other = kept.start(from).unwrap_or_else(|why| vec![why]);
                    assert!(
                        !is_session(&other, 2) && !is_session(&other, 3),
                        "{other:?}"
                    );
                    assert!(kept.last() <= session, "one session at most");
                },
            );
            assert!(
                is_session(&printed, u32::try_from(session).expect("n")),
                "{printed:?}"
            );
            assert_eq!(kept.last(), session);
            stop(&kept, &format!("run-{session}"));
        }
        assert_eq!(pin(), first, "back on the release");
        assert!(moving::undo(kept.epic, &Pace::fake(0)).is_err());
    }

    #[test]
    fn work_that_goes_on_and_an_outstanding_lift_hold_the_run() {
        let kept = Kept::new(ForgeKind::GitHub);
        let cache = kept.root.parent().and_then(Path::parent).expect("cache");
        let target = install(&cache.join("private"), "60.0.0", "patched build");
        let run = stopped(&kept, None);
        let scratch = fs::canonicalize(kept.world.scratch()).expect("scratch");
        let refused = |wanted: &str| {
            let why = move_to(&kept, &target).expect_err(wanted);
            assert!(why.contains(wanted), "{why}");
            assert!(
                !scratch
                    .join("larch/implement-epic/moves")
                    .join(kept.dir().file_name().expect("name"))
                    .exists()
            );
        };
        let meta = scratch.join("home/.claude/projects/p/driver/subagents/agent-a.meta.json");
        let ended = fs::read_to_string(&meta).expect("meta");
        fs::write(&meta, "{\"description\": \"session 1\"}").expect("live");
        refused("is not quiet");
        fs::write(&meta, ended).expect("ended");
        let registry = scratch.join("registry");
        set_test_var("LARCH_BGJOB_REGISTRY_ROOT", &registry.display().to_string());
        fs::create_dir_all(run.join("steps/s1")).expect("step");
        let job = leave(&run.join("steps/s1"), &registry, "landing-1");
        refused("landing-1");
        drop(job);
        fs::remove_dir_all(&registry).expect("registry");
        let lifts = scratch.join("larch-implement-epic-approvals");
        put(&lifts, "forge.test_7.20260101T000000Z.5.json", "{}");
        refused("an approval restoration is outstanding");
        fs::remove_dir_all(&lifts).expect("lifts");
        fs::write(&lifts, "").expect("no directory");
        refused("larch cannot tell whether an approval restoration is outstanding");
        fs::remove_file(&lifts).expect("lifts");
        // The files of a step under way, which the next session takes, are no
        // work that goes on (#10077).
        let mut step = Step::new("s1", StepKind::Issue, Some("a/app#2"));
        step.state = StepState::Doing;
        let mut table = StateTable::new(vec![step]);
        table.protocol = 2;
        let of_run = Run { dir: run.clone() };
        of_run.save_table(&table).expect("table");
        put(&run.join("steps/s1"), "findings-1.md", "f\n");
        move_to(&kept, &target).expect("quiet");
    }

    /// What is left of `--limit` goes along; none left, or unknown, takes a
    /// grant of the operator.
    #[test]
    fn a_move_carries_the_allowance_and_never_widens_it() {
        for (damage, wanted) in [(false, "exhausted"), (true, "unknown")] {
            let kept = Kept::new(ForgeKind::GitHub);
            let cache = kept.root.parent().and_then(Path::parent).expect("cache");
            let target = install(&cache.join("private"), "60.0.0", "patched build");
            let run = stopped(&kept, Some("1"));
            let limit = fs::read_to_string(kept.dir().join("limit")).expect("limit");
            let pairs = fs::read_to_string(run.join("run.tsv")).expect("run");
            put(
                &run,
                "run.tsv",
                &format!("{pairs}limit\t{}\n", limit.trim()),
            );
            for (name, text) in [
                ("limit", limit.as_str()),
                ("counted", ""),
                ("counted-copy", ""),
            ] {
                put(&run, name, text);
            }
            let printed = move_to(&kept, &target).expect("prepared").join("\n");
            assert!(!printed.contains(wanted), "{printed}");
            if damage {
                fs::write(kept.dir().join("limit"), "?\n").expect("limit");
            } else {
                for name in ["counted", "counted-copy"] {
                    put(&run, name, "s1\n");
                }
            }
            let rows = kept.sessions();
            let why = kept.start(&target).expect_err(wanted);
            assert!(why.contains(wanted), "{why}");
            assert_eq!(kept.sessions(), rows);
        }
    }

    /// Another epic keeps its installation through a move, and an installation
    /// that can't read the run's state or has changed gets no run (#9917).
    #[test]
    fn a_move_is_of_one_epic_and_needs_a_target_that_can_go_on() {
        let kept = Kept::new(ForgeKind::GitHub);
        let cache = kept.root.parent().and_then(Path::parent).expect("cache");
        let target = install(&cache.join("private"), "60.0.0", "patched build");
        stopped(&kept, None);
        let first = fs::read_to_string(kept.dir().join(INSTALLATION_FILE)).expect("pin");
        let brief = target.join(BRIEF);
        let text = fs::read(&brief).expect("brief");
        fs::remove_file(&brief).expect("removed");
        let why = move_to(&kept, &target).expect_err("no brief");
        assert!(why.contains("cannot go on with the run"), "{why}");
        fs::write(&brief, &text).expect("brief");
        move_to(&kept, &target).expect("prepared");
        assert!(
            moving::standing("a/other#9")
                .expect("another epic")
                .is_none()
        );
        fs::write(&brief, "changed").expect("changed");
        let why = kept.refused(&kept.root);
        assert!(why.contains("the required one has changed"), "{why}");
        fs::write(&brief, &text).expect("brief");
        assert!(is_session(&kept.start(&target).expect("taken"), 2));
        stop(&kept, "two");
        // The way back asks the earlier one the same.
        let other = fs::read_to_string(kept.dir().join(INSTALLATION_FILE)).expect("pin");
        let changed = move_back(&kept, &other).expect_err("another pin");
        assert!(changed.contains("is not the one the run"), "{changed}");
        let brief = kept.root.join(BRIEF);
        let text = fs::read(&brief).expect("brief");
        fs::remove_file(&brief).expect("removed");
        let why = move_back(&kept, &first).expect_err("no brief");
        assert!(why.contains("is not the one the run"), "{why}");
        fs::write(&brief, text).expect("brief");
        move_back(&kept, &first).expect("the way back");
        assert!(is_session(&kept.start(&kept.root).expect("back"), 3));
    }

    /// A world whose loops start from a release that has copies.
    fn released(kind: ForgeKind) -> (Kept, Built) {
        let mut kept = Kept::new(kind);
        let scratch = fs::canonicalize(kept.world.scratch()).expect("scratch");
        let fixture = Built::below(&scratch);
        kept.root = fixture.installed();
        set_test_release(Some(fixture.release()));
        (kept, fixture)
    }

    /// `patch use --epic` and `--undo --epic` with a copy that was built.
    #[test]
    fn patch_use_moves_a_run_to_a_copy_of_its_release_and_back() {
        let (kept, fixture) = released(ForgeKind::GitHub);
        stopped(&kept, None);
        let copy = fixture.one_fix().folder.clone();
        let pace = Pace::fake(0);
        let root = kept.root.display();
        let moved = use_with(Some(&copy), kept.epic, &pace).expect("moved");
        for line in [
            format!("moved\t{}\t{root}\t{}", kept.epic, copy.display()),
            format!("loop\t{}", kept.dir().display()),
            format!("restart\tclaude --plugin-dir '{}'", copy.display()),
            format!("resume\t/implement-epic {}", kept.epic),
        ] {
            assert!(moved.contains(&line), "{line}: {moved:?}");
        }
        let cancelled = use_with(None, kept.epic, &pace).expect("cancelled");
        let wanted = [
            format!("cancelled\t{}", kept.epic),
            format!("installation\t{root}"),
        ];
        assert_eq!(cancelled, wanted);
        use_with(Some(&copy), kept.epic, &pace).expect("moved again");
        // A copy that changed since is not run, and is again once whole.
        let brief = copy.join(BRIEF);
        let text = fs::read(&brief).expect("brief");
        fs::write(&brief, "changed").expect("changed");
        kept.refused(&copy);
        fs::write(&brief, text).expect("brief");
        assert!(is_session(&kept.start(&copy).expect("taken"), 2));
        stop(&kept, "two");
        let back = use_with(None, kept.epic, &pace).expect("back");
        assert!(
            back.contains(&format!("moved\t{}\t{}\t{root}", kept.epic, copy.display())),
            "{back:?}"
        );
        assert!(is_session(&kept.start(&kept.root).expect("released"), 3));
    }

    #[test]
    fn a_copy_of_another_release_gets_no_run() {
        let (kept, fixture) = released(ForgeKind::GitHub);
        set_test_release(Some(Release {
            projection: Some("1".repeat(40)),
            source: Some("2".repeat(40)),
        }));
        stopped(&kept, None);
        let copy = fixture.one_fix().folder.clone();
        let why = use_with(Some(&copy), kept.epic, &Pace::fake(0)).expect_err("another base");
        assert!(why.contains("build a copy of that release"), "{why}");
        assert!(moving::standing(kept.epic).expect("no move").is_none());
    }

    /// Moves the run, or cancels its move, once a start was admitted.
    struct Races<'a>(&'a dyn Fn());

    impl Stops for Races<'_> {
        fn watch(&self) -> Result<(), String> {
            (self.0)();
            Ok(())
        }

        fn stopped(&self) -> bool {
            false
        }
    }

    #[test]
    fn a_start_that_races_a_move_or_its_cancel_issues_no_session() {
        let kept = Kept::new(ForgeKind::GitHub);
        let cache = kept.root.parent().and_then(Path::parent).expect("cache");
        let target = install(&cache.join("private"), "60.0.0", "patched build");
        stopped(&kept, None);
        let rows = kept.sessions();
        let raced = |root: &Path, act: &dyn Fn()| {
            let why = kept
                .start_by(root, None, None, &Races(act))
                .expect_err("raced");
            assert!(why.contains("while this start began"), "{why}");
            assert_eq!(kept.sessions(), rows, "no session is issued");
        };
        raced(&kept.root, &|| {
            move_to(&kept, &target).expect("prepared");
        });
        raced(&target, &|| {
            moving::undo(kept.epic, &Pace::fake(0)).expect("cancelled");
        });
        // While the start is admitted, once it has read the moves.
        let kept = Rc::new(kept);
        for (root, prepares) in [(&kept.root, true), (&target, false)] {
            let (its, to) = (Rc::clone(&kept), target.clone());
            moving::set_meanwhile(Rc::new(move || {
                if prepares {
                    move_to(&its, &to).expect("prepared");
                } else {
                    moving::undo(its.epic, &Pace::fake(0)).expect("cancelled");
                }
            }));
            let why = kept.start(root).expect_err("raced");
            assert!(why.contains("while this start began"), "{why}");
            assert_eq!(kept.sessions(), rows, "no session is issued");
        }
        // The start let go of the loop's lock, so the move goes on.
        move_to(&kept, &target).expect("prepared again");
        assert!(is_session(&kept.start(&target).expect("taken"), 2));
    }

    /// A run that was never moved leaves nothing that an earlier launcher does
    /// not know (#9917).
    #[test]
    fn a_run_that_was_never_moved_has_no_record_of_moves() {
        let kept = Kept::new(ForgeKind::GitHub);
        stopped(&kept, None);
        assert!(is_session(&kept.start(&kept.root).expect("goes on"), 2));
        assert!(moving::undo(kept.epic, &Pace::fake(0)).is_err());
        let scratch = kept.world.scratch();
        assert!(!scratch.join("larch/implement-epic/moves").exists());
    }

    /// The record is the machine's, so another Claude account follows the same
    /// move. It can't prepare one: it can't read the stopped session (#9917).
    #[test]
    fn two_accounts_of_one_machine_share_a_move() {
        let kept = Kept::new(ForgeKind::GitHub);
        let cache = kept.root.parent().and_then(Path::parent).expect("cache");
        let target = install(&cache.join("private"), "60.0.0", "patched build");
        stopped(&kept, None);
        let scratch = fs::canonicalize(kept.world.scratch()).expect("scratch");
        let account = |dir: &str| {
            let dir = scratch.join(dir).display().to_string();
            set_test_var("CLAUDE_CONFIG_DIR", &dir);
        };
        account("other");
        let why = move_to(&kept, &target).expect_err("the other account");
        assert!(why.contains("outside the transcript root"), "{why}");
        account("home/.claude");
        move_to(&kept, &target).expect("the run's own account");
        account("other");
        let there = kept.start(&kept.root).expect("handed over");
        assert!(there[0].starts_with("installation\t"), "{there:?}");
        assert!(is_session(&kept.start(&target).expect("taken"), 2));
        account("home/.claude");
        let there = kept.start(&kept.root).expect("handed over");
        assert!(there[0].starts_with("installation\t"), "{there:?}");
        assert_eq!(kept.last(), 2, "one session");
    }

    /// Another place of the plugin, which only a move goes to.
    fn beside(kept: &Kept, name: &str) -> PathBuf {
        let cache = kept.root.parent().and_then(Path::parent).expect("cache");
        install(&cache.join(name), "60.0.0", &format!("{name} build"))
    }

    fn undo(kept: &Kept) -> Result<Vec<String>, String> {
        moving::undo(kept.epic, &Pace::fake(0))
    }

    fn pin_text(kept: &Kept) -> String {
        fs::read_to_string(kept.dir().join(INSTALLATION_FILE)).expect("pin")
    }

    /// The file `name` that larch keeps of the epic's moves or installations.
    fn state_file(kept: &Kept, of: &str) -> PathBuf {
        let state = kept.world.scratch().join("larch/implement-epic");
        let name = if of == "moves" {
            let dir = kept.dir();
            dir.file_name().expect("name").to_owned()
        } else {
            larch_core::hex_lower(&Sha256::digest(kept.epic)).into()
        };
        state.join(of).join(name)
    }

    fn says<T: std::fmt::Debug>(done: Result<T, String>, wanted: &str) {
        let why = done.expect_err(wanted);
        assert!(why.contains(wanted), "{wanted}: {why}");
    }

    /// Two preparations at once, and a second one of another place (#9917).
    #[test]
    fn a_second_preparation_never_replaces_the_first() {
        let kept = Rc::new(Kept::new(ForgeKind::GitHub));
        let (one, two) = (beside(&kept, "one"), beside(&kept, "two"));
        stopped(&kept, None);
        let printed = move_to(&kept, &one).expect("prepared");
        says(move_to(&kept, &two), "is to go on with larch at");
        let record = || fs::read_to_string(state_file(&kept, "moves")).expect("record");
        let was = record();
        assert_eq!(move_to(&kept, &one), Ok(printed.clone()));
        assert_eq!(record(), was);
        undo(&kept).expect("cancelled");
        assert!(!state_file(&kept, "moves").exists());
        for (root, same) in [(&two, false), (&one, true)] {
            let (its, first) = (Rc::clone(&kept), one.clone());
            moving::set_meanwhile(Rc::new(move || {
                move_to(&its, &first).expect("the first");
            }));
            let done = move_to(&kept, root);
            if same {
                assert_eq!(done, Ok(printed.clone()));
            } else {
                says(done, "is to go on with larch at");
            }
            assert_eq!(record().matches("\nmove\t").count(), 1);
            assert!(record().contains(&one.display().to_string()));
            undo(&kept).expect("cancelled");
        }
    }

    /// A verb that was admitted before the move, and waited for its lock.
    #[test]
    fn a_verb_queued_behind_a_preparation_writes_nothing() {
        for kind in KINDS {
            let kept = Kept::new(kind);
            let target = beside(&kept, "private");
            let run = Run {
                dir: stopped(&kept, None),
            };
            move_to(&kept, &target).expect("prepared");
            let body = || kept.world.forge.state().issues[kept.epic].body.clone();
            let was = body();
            let settings = Run::settings().expect("settings");
            let entry = ["- a rule".to_owned()];
            let ruled = with_forge(kept.epic, async |forge, pace| {
                write_rule(forge, pace, &settings, kept.epic, &entry).await
            });
            says(ruled.map(|done| done.lines), "is to go on with larch at");
            let locks = epic_locks(kept.epic, &kept.scratch, &|_| None).expect("locks");
            for own in [None, Some(&run)] {
                let held = with_forge(kept.epic, async |_, pace| {
                    moving::hold_epic(pace, &locks.write, "checkpoint", kept.epic, own).await
                });
                says(held, "is to go on with larch at");
                assert!(!locks.write.exists(), "the lock is let go");
            }
            let args = migrating_args(&kept);
            says(
                migrating::migrate(&args).map(|done| done.lines),
                "is to go on with larch at",
            );
            assert_eq!(body(), was);
        }
    }

    fn migrating_args(kept: &Kept) -> crate::implement_epic_commands::MigrateArgs {
        let scratch = kept.scratch.display().to_string();
        let line = [
            "x",
            "migrate",
            "--epic",
            kept.epic,
            "--scratch",
            &scratch,
            "--step",
            "s1",
            "--head",
            "a/app#1=x",
        ];
        match Line::try_parse_from(line).expect("migrate").verb {
            ImplementEpicCommand::Migrate(args) => args,
            _ => panic!("migrate"),
        }
    }

    /// The last session's run `run` has the loop's limit and counted `steps`.
    fn spend(kept: &Kept, run: &Path, steps: &str) {
        let limit = fs::read_to_string(kept.dir().join("limit")).expect("limit");
        let pairs = fs::read_to_string(run.join("run.tsv")).expect("run");
        let pairs = format!("{pairs}limit\t{}\n", limit.trim());
        let session = format!("{} {}\n", kept.last(), kept.last_id());
        for (name, text) in [
            ("session", session.as_str()),
            ("run.tsv", pairs.as_str()),
            ("limit", limit.as_str()),
            ("counted", steps),
            ("counted-copy", steps),
        ] {
            put(run, name, text);
        }
    }

    /// A start cut at any write leaves what is left of `--limit` known, for a
    /// repeat and for a cancel, on the way there and back (#9917).
    #[test]
    fn a_crash_at_any_write_of_a_moved_start_keeps_the_allowance() {
        let kept = Kept::new(ForgeKind::GitHub);
        let target = beside(&kept, "private");
        spend(&kept, &stopped(&kept, Some("5")), "s1\n");
        let first = pin_text(&kept);
        let left = || {
            let rows = ledger(&kept.dir()).expect("ledger");
            let body = kept.world.forge.state().issues[kept.epic].body.clone();
            allowance::left(&kept.dir(), kept.epic, &rows, &body).line(kept.epic, "")
        };
        let files = || {
            ["limit", "first"].map(|name| fs::read_to_string(kept.dir().join(name)).expect("kept"))
        };
        for (session, was, to) in [(2, 4, &target), (3, 3, &kept.root)] {
            let prepare = || {
                if session == 2 {
                    move_to(&kept, to)
                } else {
                    move_back(&kept, &first)
                }
            };
            let cancel = || {
                if session == 2 {
                    undo(&kept)
                } else {
                    move_to(&kept, &target)
                }
            };
            let wanted = left();
            assert!(wanted.contains(&format!("--limit {was}")), "{wanted}");
            let (before, pin) = (files(), pin_text(&kept));
            prepare().expect("prepared");
            crash_each(
                || kept.start(to),
                || {
                    if kept.last() < session {
                        assert_eq!(left(), wanted, "a repeat");
                        let printed = cancel().expect("cancelled");
                        assert!(printed[0].starts_with("cancelled"), "{printed:?}");
                        assert_eq!((files(), pin_text(&kept)), (before.clone(), pin.clone()));
                        assert_eq!(left(), wanted, "a cancel");
                        prepare().expect("prepared again");
                    }
                },
            );
            assert_eq!(kept.last(), session);
            let now = files();
            assert!(now[0].starts_with(&format!("{was}/")), "{now:?}");
            assert_eq!(now[1], format!("{session}\n"));
            let run = stop(&kept, &format!("run-{session}"));
            spend(&kept, &run, "s2\n");
        }
    }

    /// Without the record of a move, or with another pin than the move's at the
    /// same root, nothing runs, from either installation (#9917).
    #[test]
    fn a_lost_record_or_another_pin_permits_nothing() {
        for kind in KINDS {
            let kept = Kept::new(kind);
            let target = beside(&kept, "private");
            stopped(&kept, None);
            move_to(&kept, &target).expect("prepared");
            let record = state_file(&kept, "moves");
            let text = fs::read(&record).expect("record");
            let nothing = |run: &Path, wanted: &str| {
                for root in [&kept.root, &target] {
                    assert!(kept.refused(root).contains(wanted));
                    let run = run.display().to_string();
                    let why = why(&["price", "--run", &run]);
                    assert!(why.contains(wanted), "{why}");
                }
            };
            let one = kept.scratch.join("implement-epic/one");
            fs::remove_file(&record).expect("lost");
            nothing(&one, "it is missing");
            says(undo(&kept), "it is missing");
            fs::write(&record, &text).expect("restored");
            assert!(is_session(&kept.start(&target).expect("taken"), 2));
            let two = kept.run("two");
            fs::remove_file(&record).expect("lost");
            nothing(&two, "it is missing");
            fs::write(&record, &text).expect("restored");
            let pin = pin_text(&kept);
            for changed in [pin.replace(&"2".repeat(40), &"3".repeat(40)), String::new()] {
                assert_ne!(changed, pin);
                put(&kept.dir(), INSTALLATION_FILE, &changed);
                nothing(&two, "is not the record of larch at");
            }
            put(&kept.dir(), INSTALLATION_FILE, &pin);
            assert!(is_session(&kept.start(&target).expect("goes on"), 3));
        }
    }

    /// The last session ends its run, as `loop-end` records it.
    fn finish(kept: &Kept, run: &Path, verdict: &str) {
        kept.hand_back(run, verdict);
        let locks = epic_locks(kept.epic, &kept.scratch, &|_| None).expect("locks");
        moving::keep_up(kept.epic, &kept.dir(), &Pace::fake(0), &locks).expect("noted");
        release_loop(&Pace::fake(0), &locks, kept.epic, std::process::id()).expect("released");
    }

    /// Two moves of an epic, whose loops are in two scratch directories: the
    /// run before either stays superseded, also once both are over and the
    /// first loop is lost (#9917).
    #[test]
    fn the_run_before_each_move_stays_superseded() {
        let mut kept = Kept::new(ForgeKind::GitHub);
        let target = beside(&kept, "private");
        let mut old = Vec::new();
        for scratch in ["", "elsewhere"] {
            kept.scratch = kept.scratch.join(scratch);
            fs::create_dir_all(&kept.scratch).expect("scratch");
            old.push(stopped(&kept, None));
            move_to(&kept, &target).expect("prepared");
            kept.start(&target).expect("taken");
            for run in &old {
                let text = run.display().to_string();
                let why = why(&["price", "--run", &text]);
                assert!(why.contains("is superseded"), "{why}");
                let file = run.join("continue.md");
                let started = kept.start_with(&target, Some(&file), None);
                says(started, "is superseded");
            }
            let two = kept.run("two");
            // Its limit ended the run, which goes on by its own continuation,
            // named or not, and never by the one before the move.
            finish(&kept, &two, "limit");
            let body = kept.world.forge.state().issues[kept.epic].body.clone();
            put(&two, "epic.md", &body);
            for run in [&two, old.last().expect("run")] {
                put(run, "continue.md", &format!("{CONTINUATION}unwritten\n"));
            }
            let rows = kept.sessions();
            let carried = kept.start(&kept.root).expect("the copy's");
            assert!(carried[0].starts_with("installation\t"), "{carried:?}");
            let named = |run: &Path| run.join("continue.md").display().to_string();
            let before = named(old.last().expect("run"));
            let swapped = rows.replace(&named(&two), &before);
            let swapped = swapped.replace("\tlimit\t", "\tnext\t");
            put(&kept.dir(), "sessions.tsv", &swapped);
            says(kept.start(&target), "is superseded");
            put(
                &kept.dir(),
                "sessions.tsv",
                &rows.replace("\tlimit\t", "\tdone\t"),
            );
        }
        // Both are over, and a start in a third place finds the old owner.
        kept.scratch = kept.scratch.join("third");
        fs::create_dir_all(&kept.scratch).expect("scratch");
        for run in &old {
            let file = run.join("continue.md");
            says(
                kept.start_with(&kept.root, Some(&file), None),
                "is superseded",
            );
        }
        assert!(is_session(&kept.start(&kept.root).expect("a new run"), 1));
        let text = old[0].display().to_string();
        let loop_dir = old[0].with_file_name(kept.dir().file_name().expect("name"));
        fs::remove_dir_all(loop_dir).expect("lost");
        assert!(why(&["price", "--run", &text]).contains("is superseded"));
    }

    #[test]
    fn the_same_reference_on_another_host_is_another_epic() {
        let kept = Kept::new(ForgeKind::GitHub);
        let target = beside(&kept, "private");
        stopped(&kept, None);
        let record = state_file(&kept, "installations");
        let known = |dir: &Path| {
            fs::create_dir_all(dir).expect("dir");
            fs::copy(kept.dir().join("sessions.tsv"), dir.join("sessions.tsv")).expect("ledger");
            let text = fs::read_to_string(&record).expect("record");
            let line = format!("{}\t{}\n", dir.display(), "0".repeat(64));
            fs::write(&record, text + &line).expect("record");
        };
        known(&v2_loop_dir(&kept.scratch, "other.test", kept.epic));
        move_to(&kept, &target).expect("its own host's");
        undo(&kept).expect("cancelled");
        let second = v2_loop_dir(&kept.scratch.join("b"), "forge.test", kept.epic);
        known(&second);
        says(move_to(&kept, &target), "Choose the one that goes on");
        fs::rename(&second, kept.scratch.join("aside")).expect("aside");
        move_to(&kept, &target).expect("the one left");
    }

    #[test]
    fn a_verb_that_names_only_its_epic_is_held_to_the_move() {
        for kind in KINDS {
            let kept = Kept::new(kind);
            let target = beside(&kept, "private");
            stopped(&kept, None);
            let old = kept.last_id();
            let scratch = kept.scratch.display().to_string();
            let migrate = [
                "migrate",
                "--epic",
                kept.epic,
                "--scratch",
                &scratch,
                "--step",
                "s1",
                "--head",
                "a/app#1=x",
            ];
            let record = |key: &str| {
                why(&[
                    "record-session",
                    "--epic",
                    kept.epic,
                    "--session",
                    "1",
                    "--key",
                    key,
                    "--note",
                    "late",
                ])
            };
            move_to(&kept, &target).expect("prepared");
            for why in [why(&migrate), record(&old)] {
                assert!(why.contains("is to go on with larch at"), "{why}");
            }
            kept.start(&target).expect("taken");
            assert!(record(&old).contains("is superseded"));
            for why in [why(&migrate), record(&kept.last_id())] {
                assert!(!why.contains("larch at"), "{why}");
            }
        }
    }

    /// A job of a session that ended `next` still holds the run.
    #[test]
    fn work_an_earlier_concluded_session_left_holds_the_run() {
        let kept = Kept::new(ForgeKind::GitHub);
        let target = beside(&kept, "private");
        let one = stopped(&kept, None);
        let rows = kept.sessions().replace("\tblocked\t", "\tnext\t");
        put(&kept.dir(), "sessions.tsv", &rows);
        kept.start(&kept.root).expect("second");
        // The first session's agent stays in the transcript.
        let agents = kept
            .world
            .scratch()
            .join("home/.claude/projects/p/driver/subagents");
        for name in ["agent-b.jsonl", "agent-b.meta.json"] {
            let from = agents.join(name.replace('b', "a"));
            fs::copy(from, agents.join(name)).expect("the first agent");
        }
        stop(&kept, "two");
        let registry = kept.scratch.join("registry");
        set_test_var("LARCH_BGJOB_REGISTRY_ROOT", &registry.display().to_string());
        fs::create_dir_all(one.join("steps/s1")).expect("step");
        let job = leave(&one.join("steps/s1"), &registry, "landing-1");
        says(move_to(&kept, &target), "landing-1");
        // Its run can't be told from another's: the job is not overlooked.
        let pairs = one.join("run.tsv");
        let text = fs::read_to_string(&pairs).expect("run.tsv");
        for damaged in [
            b"\xff".to_vec(),
            text.replace("id\t", "was\t").into_bytes(),
            format!("{text}session\t7\n").into_bytes(),
            Vec::new(),
        ] {
            fs::write(&pairs, damaged).expect("damaged");
            says(move_to(&kept, &target), "run.tsv");
        }
        // The sweep for its job compares each identity as it is written.
        for key in ["epic", "session", "id"] {
            let value = text
                .lines()
                .find_map(|line| line.strip_prefix(key)?.strip_prefix('\t'))
                .expect(key);
            let line = format!("\n{key}\t{value}\n");
            for blank in [format!("{value} "), format!(" {value}")] {
                let padded = format!("\n{text}").replace(&line, &format!("\n{key}\t{blank}\n"));
                fs::write(&pairs, padded.trim_start_matches('\n')).expect("padded");
                says(
                    move_to(&kept, &target),
                    &format!("blanks around its `{key}`"),
                );
            }
        }
        let numbered = text.replace("session\t1\n", "session\t01\n");
        assert_ne!(numbered, text);
        fs::write(&pairs, numbered).expect("another spelling");
        says(move_to(&kept, &target), "it names no session");
        fs::write(&pairs, &text).expect("put back");
        let first = ledger(&kept.dir()).expect("ledger")[0].id.clone();
        for (own, wanted) in [
            (format!("1 {first} \n"), "names another session"),
            (format!(" 1 {first}\n"), "names another session"),
            // As larch writes it.
            (format!("1 {first}\n"), "landing-1"),
        ] {
            put(&one, "session", &own);
            says(move_to(&kept, &target), wanted);
        }
        // Another epic's directory and another loop's say whose they are.
        let other = one.with_file_name("other");
        put(&other, "epic", "a/other#9\n");
        put(&other, "run.tsv", "damaged");
        let earlier = one.with_file_name("earlier");
        let id = "id\t20200101T000000Z-abcd\nwas\t";
        put(&earlier, "epic", &format!("{}\n", kept.epic));
        put(&earlier, "run.tsv", &text.replacen("id\t", id, 1));
        says(move_to(&kept, &target), "landing-1");
        drop(job);
        fs::remove_dir_all(&registry).expect("registry");
        fs::remove_file(agents.join("agent-b.meta.json")).expect("lost");
        fs::remove_file(agents.join("agent-b.jsonl")).expect("lost");
        says(move_to(&kept, &target), "session 1 unsure");
    }

    #[test]
    fn a_move_needs_protocol_2_and_answers_it_can_read() {
        let kept = Kept::new(ForgeKind::GitHub);
        let target = beside(&kept, "private");
        let run = stopped(&kept, None);
        for (file, text) in [
            (kept.dir().join("protocol"), "1\n"),
            (run.join("protocol"), "1\n"),
            (kept.dir().join("answered.tsv"), "no header\n"),
        ] {
            let was = fs::read(&file).ok();
            fs::write(&file, text).expect("changed");
            let why = move_to(&kept, &target).expect_err(text);
            let name = file.file_name().expect("name").to_string_lossy();
            assert!(why.contains("protocol 2") || why.contains(&*name), "{why}");
            match was {
                Some(was) => fs::write(&file, was).expect("put back"),
                None => fs::remove_file(&file).expect("removed"),
            }
        }
        let answers = kept.dir().join("answers.md");
        fs::create_dir(&answers).expect("unreadable");
        says(move_to(&kept, &target), "answers.md");
        fs::remove_dir(&answers).expect("removed");
        let body = kept.world.forge.state().issues[kept.epic].body.clone();
        let set = |body: &str| {
            let mut state = kept.world.forge.state();
            body.clone_into(&mut state.issues.get_mut(kept.epic).expect("epic").body);
        };
        set(&body.replace("Protocol: 2", "Protocol: 1"));
        says(move_to(&kept, &target), "is of protocol 1");
        set(&body);
        move_to(&kept, &target).expect("quiet");
    }

    /// The copy a session ran, by the pin it was issued under.
    #[test]
    fn a_session_ran_the_copy_its_own_pin_names() {
        let (kept, fixture) = released(ForgeKind::GitHub);
        let pace = Pace::fake(0);
        let one = Run {
            dir: stopped(&kept, None),
        };
        let first = kept.last_id();
        let copy = fixture.one_fix();
        use_with(Some(&copy.folder), kept.epic, &pace).expect("moved");
        kept.start(&copy.folder).expect("taken");
        let patch = Ran::Copy(Some(copy.manifest.id.clone()));
        let second = kept.last_id();
        let of = |run: Option<&Run>, key: &str| moving::ran(kept.epic, run, key);
        assert_eq!(of(None, &second), Ok(patch));
        let two = Run {
            dir: stop(&kept, "two"),
        };
        use_with(None, kept.epic, &pace).expect("back");
        kept.start(&kept.root).expect("released");
        let third = kept.last_id();
        for (run, key, wanted) in [
            (Some(&one), &first, None),
            (None, &first, None),
            (Some(&two), &second, Some(copy.manifest.id.clone())),
            (None, &second, Some(copy.manifest.id.clone())),
            (None, &third, None),
        ] {
            assert_eq!(of(run, key), Ok(Ran::Copy(wanted)), "{key}");
        }
        assert_eq!(of(None, "20200101T000000Z-abcd"), Ok(Ran::Unrecorded));
        // The run's copy of its pin says otherwise.
        fs::copy(
            one.dir.join(INSTALLATION_FILE),
            two.dir.join(INSTALLATION_FILE),
        )
        .expect("another pin");
        says(of(Some(&two), &second), "more than one installation");
    }

    /// `record-session --key` of session 3, whose loop's ledger is lost, names
    /// the copy `patch` in a first costs comment, and writes none once this
    /// machine has two pins for the loop.
    fn a_lost_loops_key_is_published(kept: &Kept, key: &str, patch: &str) {
        let request = |id: &str| {
            format!(
                "{{\"type\":\"assistant\",\"timestamp\":\"2026-01-01T00:01:00Z\",\"message\":{{\"id\":\"{id}\",\"model\":\"claude-haiku-5-5\",\"content\":[],\"usage\":{{\"input_tokens\":0,\"output_tokens\":1000}}}}}}\n"
            )
        };
        let world = fs::canonicalize(kept.world.scratch()).expect("scratch");
        let project = world.join("home/.claude/projects/p");
        put(&project, "driver.jsonl", &request("d1"));
        bind(&world, key, &project.join("driver.jsonl"));
        let agents = project.join("driver/subagents");
        put(&agents, "agent-c.jsonl", &request("m1"));
        put(
            &agents,
            "agent-c.meta.json",
            "{\"description\": \"session 3\"}",
        );
        let record = || {
            let line = [
                "implement-epic",
                "record-session",
                "--epic",
                kept.epic,
                "--session",
                "3",
                "--key",
                key,
                "--note",
                "late",
            ];
            dispatch(Line::try_parse_from(line).expect("a verb").verb)
        };
        let costs = || -> Vec<String> {
            let comments = kept.world.forge.state().issues[kept.epic].comments.clone();
            comments
                .into_iter()
                .map(|comment| comment.body)
                .filter(|body| body.starts_with(&format!("<!-- implement-epic:costs:{key}")))
                .collect()
        };
        let known = state_file(kept, "installations");
        let text = fs::read_to_string(&known).expect("record");
        let release = text
            .lines()
            .find_map(|line| line.split_once('\t').filter(|(own, _)| *own != key))
            .map(|(_, sha)| sha)
            .expect("the release's pin");
        assert!(!text.contains(&format!("{key}\t{release}\n")));
        assert_eq!(costs(), Vec::<String>::new());
        fs::write(&known, format!("{key}\t{release}\n{text}")).expect("two pins");
        says(
            record().map(|done| done.lines),
            "more than one installation",
        );
        assert_eq!(costs(), Vec::<String>::new(), "nothing was published");
        fs::write(&known, text).expect("put back");
        let done = record().expect("recorded");
        assert_eq!(done.code, 0, "{:?}", done.lines);
        let written = costs().join("\n");
        assert!(
            written.lines().any(|line| line == format!("patch {patch}")),
            "{written}"
        );
    }

    /// Once a moved run ended and its ledger is lost, a key is judged and
    /// priced by the loop its binding names (#9917).
    #[test]
    fn a_key_outlives_its_ledger_by_its_binding() {
        let (mut kept, fixture) = released(ForgeKind::GitHub);
        let pace = Pace::fake(0);
        kept.start(&kept.root).expect("first");
        let early = kept.last_id();
        stop(&kept, "one");
        let rows = kept.sessions().replace("\tblocked\t", "\tnext\t");
        put(&kept.dir(), "sessions.tsv", &rows);
        kept.start(&kept.root).expect("second");
        let agents = kept
            .world
            .scratch()
            .join("home/.claude/projects/p/driver/subagents");
        for name in ["agent-b.jsonl", "agent-b.meta.json"] {
            let from = agents.join(name.replace('b', "a"));
            fs::copy(from, agents.join(name)).expect("the first agent");
        }
        let stopped = kept.last_id();
        stop(&kept, "two");
        let copy = fixture.one_fix();
        use_with(Some(&copy.folder), kept.epic, &pace).expect("moved");
        kept.start(&copy.folder).expect("taken");
        let third = kept.last_id();
        let run = kept.run("three");
        finish(&kept, &run, "done");
        fs::remove_dir_all(kept.dir()).expect("lost");
        kept.scratch = kept.scratch.join("elsewhere");
        let record = |key: &str| {
            why(&[
                "record-session",
                "--epic",
                kept.epic,
                "--session",
                "1",
                "--key",
                key,
                "--note",
                "late",
            ])
        };
        for key in [&early, &stopped] {
            let why = record(key);
            assert!(why.contains("is superseded"), "{key}: {why}");
        }
        let why = record(&third);
        assert!(!why.contains("is superseded"), "{why}");
        let of = |key: &str| moving::ran(kept.epic, None, key);
        assert_eq!(of(&early), Ok(Ran::Copy(None)));
        assert_eq!(of(&third), Ok(Ran::Copy(Some(copy.manifest.id.clone()))));
        a_lost_loops_key_is_published(&kept, &third, &copy.manifest.id);
        // The machine's record of the stopped loop says otherwise.
        let known = state_file(&kept, "installations");
        let text = fs::read_to_string(&known).expect("record");
        let changed: String = text
            .lines()
            .map(|line| match line.split_once('\t') {
                Some((id, _)) if id == early => format!("{id}\t{}\n", "0".repeat(64)),
                _ => format!("{line}\n"),
            })
            .collect();
        assert_ne!(changed, text);
        fs::write(&known, changed).expect("changed");
        says(of(&early), "more than one installation");
    }

    /// The record of another epic's moves is none of this one's business; a
    /// damaged one of its own still refuses (#9917).
    #[test]
    fn a_damaged_record_holds_its_own_epic_alone() {
        let kept = Kept::new(ForgeKind::GitHub);
        kept.start(&kept.root).expect("first");
        let run = Run {
            dir: kept.run("one"),
        };
        let ran = || moving::ran(kept.epic, Some(&run), &kept.last_id());
        let record = state_file(&kept, "moves");
        let other = record.with_file_name("loop-forge.test_2fa_2fother_239");
        fs::create_dir_all(record.parent().expect("moves")).expect("moves");
        for damaged in [&other, &record] {
            fs::write(damaged, b"moves\t1\n\xff").expect("damaged");
            assert_eq!(ran().is_ok(), damaged == &other, "{}", damaged.display());
        }
    }

    /// One reference on two hosts, whose installations are recorded together:
    /// the damaged records of one say nothing of the other's sessions (#9917).
    #[test]
    fn a_damaged_move_on_another_host_holds_no_other_run() {
        for kind in KINDS {
            let kept = Kept::new(kind);
            kept.start(&kept.root).expect("first");
            let run = Run {
                dir: kept.run("one"),
            };
            let there = v2_loop_dir(&kept.scratch.join("b"), "other.test", kept.epic);
            put(&there, "sessions.tsv", "no ledger\n");
            let known = state_file(&kept, "installations");
            let text = fs::read_to_string(&known).expect("record");
            let line = format!("{}\t{}\n", there.display(), "0".repeat(64));
            fs::write(&known, line + &text).expect("record");
            let own = state_file(&kept, "moves");
            let other = own.with_file_name(there.file_name().expect("name"));
            let key = kept.last_id();
            let of = |run: Option<&Run>, key: &str| moving::ran(kept.epic, run, key);
            let damaged = "larch cannot tell which installation";
            fs::create_dir_all(own.parent().expect("moves")).expect("moves");
            fs::write(&other, "damaged").expect("damaged");
            assert_eq!(of(Some(&run), &key), Ok(Ran::Copy(None)), "by its run");
            assert_eq!(of(None, &key), Ok(Ran::Copy(None)), "by its binding");
            // Of a session that names no loop, either host's may be the one.
            says(of(None, "20200101T000000Z-abcd"), damaged);
            fs::rename(&other, &own).expect("its own");
            for run in [Some(&run), None] {
                says(of(run, &key), damaged);
            }
        }
    }

    /// What version 58 left of the epic beside a protocol-2 loop, its ended
    /// loop and its runs, is no run of that loop (#9917).
    #[test]
    fn an_ended_version_58_loop_does_not_hold_the_run() {
        for kind in KINDS {
            let kept = Kept::new(kind);
            let target = beside(&kept, "private");
            stopped(&kept, None);
            let slug = kept.epic.replace(['/', '#', '&'], "-");
            let epic = format!("{}\n", kept.epic);
            let old = kept.dir().with_file_name(format!("loop-{slug}"));
            let ran = kept
                .dir()
                .with_file_name(format!("{slug}-20250101T000000Z"));
            for (path, text) in [("epic", epic.as_str()), ("sessions", "1\n")] {
                put(&old, path, text);
            }
            for (path, text) in [
                ("epic", epic.as_str()),
                ("session", "1 20250101T000000Z\n"),
                ("state.tsv", ""),
            ] {
                put(&ran, path, text);
            }
            says(move_to(&kept, &target), "run.tsv");
            let handback = format!(
                "session: 1\nverdict: blocked\nrun: {}\ncontinuation: none\nsummary: none\nwhy: it stopped\n",
                ran.display()
            );
            put(&old, "session-1.md", &handback);
            let own = kept.dir().join("session-1.md");
            let text = fs::read_to_string(&own).expect("hand-back");
            // With the loop's own hand-back, and by its newest run without.
            for text in [text.as_str(), "damaged\n"] {
                fs::write(&own, text).expect("hand-back");
                move_to(&kept, &target).expect("moved");
                undo(&kept).expect("cancelled");
            }
            // One that still runs holds it, until it is marked ended.
            put(
                &old,
                "session-1.md",
                &handback
                    .replace("blocked", "next")
                    .replace("continuation: none", "continuation: epic"),
            );
            says(move_to(&kept, &target), "run.tsv");
            put(&old, "ended", "refused 60.0.0 2026-01-01T00:00:00Z\n");
            // A protocol-2 run that can't be read still holds it.
            let cut = kept.dir().with_file_name("cut");
            put(&cut, "epic", &epic);
            put(&cut, "protocol", "2\n");
            says(move_to(&kept, &target), "run.tsv");
            fs::remove_dir_all(&cut).expect("removed");
            move_to(&kept, &target).expect("moved");
        }
    }

    /// A moved run that ended needs its directory no more; one that did not is
    /// given up on the operator's word, once its ledger is lost (#9917).
    #[test]
    fn a_lost_scratch_directory_does_not_hold_a_moved_epic_for_good() {
        for ended in [true, false] {
            let mut kept = Kept::new(ForgeKind::GitHub);
            let target = beside(&kept, "private");
            let one = stopped(&kept, None);
            move_to(&kept, &target).expect("prepared");
            kept.start(&target).expect("taken");
            let run = kept.run("two");
            let give_up =
                |words: &str| moving::give_up(kept.epic, words, &typed_here(words), &Pace::fake(0));
            let words = format!("Give up  the moved run of {}\n", kept.epic);
            if ended {
                finish(&kept, &run, "done");
                says(give_up(&words), "has ended");
            } else {
                stop(&kept, "two");
                says(give_up(&words), "it is not given up");
            }
            fs::remove_dir_all(kept.dir()).expect("lost");
            if !ended {
                let why = kept.refused(&target);
                assert!(why.contains("patch use --give-up"), "{why}");
                let unsaid = moving::give_up(kept.epic, &words, &[], &Pace::fake(0));
                assert!(unsaid.is_err());
                for other in [
                    "Give it up.".to_owned(),
                    format!("Look at {} first.", kept.epic),
                    format!("Do not give up the moved run of {}", kept.epic),
                    format!("give up the moved run of {}0", kept.epic),
                ] {
                    says(give_up(&other), "do not give up the moved run");
                }
                assert_eq!(
                    give_up(&words),
                    Ok(vec![format!("given-up\t{}", kept.epic)])
                );
            }
            let text = one.display().to_string();
            assert!(why(&["price", "--run", &text]).contains("is superseded"));
            kept.scratch = kept.scratch.join("elsewhere");
            fs::create_dir_all(&kept.scratch).expect("scratch");
            let file = one.join("continue.md");
            says(
                kept.start_with(&kept.root, Some(&file), None),
                "is superseded",
            );
            assert!(is_session(&kept.start(&kept.root).expect("a new run"), 1));
        }
    }

    /// `--undo` again never cancels the way back; the copy it leaves does.
    #[test]
    fn a_repeated_undo_says_the_way_back_again() {
        let (kept, fixture) = released(ForgeKind::GitHub);
        let pace = Pace::fake(0);
        stopped(&kept, None);
        let copy = fixture.one_fix().folder.clone();
        use_with(Some(&copy), kept.epic, &pace).expect("moved");
        kept.start(&copy).expect("taken");
        stop(&kept, "two");
        let printed = undo(&kept).expect("back");
        let record = fs::read(state_file(&kept, "moves")).expect("record");
        assert_eq!(undo(&kept), Ok(printed));
        assert_eq!(
            fs::read(state_file(&kept, "moves")).expect("record"),
            record
        );
        let there = kept.start(&copy).expect("handed over");
        assert!(there[0].starts_with(&format!("installation\t{}", kept.root.display())));
        let cancelled = use_with(Some(&copy), kept.epic, &pace).expect("cancelled");
        assert!(cancelled.contains(&format!("cancelled\t{}", kept.epic)));
        assert!(is_session(&kept.start(&copy).expect("stays"), 3));
    }

    /// There, back and there again: the last is a move forward, which `--undo`
    /// cancels (#9917).
    #[test]
    fn a_second_move_to_the_same_copy_is_cancelled_by_undo() {
        let (kept, fixture) = released(ForgeKind::GitHub);
        let pace = Pace::fake(0);
        stopped(&kept, None);
        let copy = fixture.one_fix().folder.clone();
        use_with(Some(&copy), kept.epic, &pace).expect("moved");
        kept.start(&copy).expect("taken");
        stop(&kept, "two");
        undo(&kept).expect("back");
        kept.start(&kept.root).expect("taken back");
        let run = stop(&kept, "three").display().to_string();
        use_with(Some(&copy), kept.epic, &pace).expect("moved again");
        let why = why(&["price", "--run", &run]);
        assert!(why.contains("patch use --undo --epic"), "{why}");
        let cancelled = undo(&kept).expect("cancelled");
        assert!(cancelled.contains(&format!("cancelled\t{}", kept.epic)));
        assert!(is_session(&kept.start(&kept.root).expect("stays"), 4));
    }

    /// Back and forth between two copies by their folders: `--undo` cancels the
    /// move that a folder was named for, and says its own again (#9917).
    #[test]
    fn a_move_back_by_its_folder_is_cancelled_by_undo() {
        let (kept, fixture) = released(ForgeKind::GitHub);
        let pace = Pace::fake(0);
        stopped(&kept, None);
        let one = fixture.one_fix().folder.clone();
        let two = fixture.both_fixes().folder.clone();
        let go = |to: &Path, run: &str| {
            use_with(Some(to), kept.epic, &pace).expect("moved");
            kept.start(to).expect("taken");
            stop(&kept, run)
        };
        go(&one, "two");
        let run = go(&two, "three").display().to_string();
        let marks = || {
            let text = fs::read_to_string(state_file(&kept, "moves")).expect("record");
            let moves = text.lines().filter(|line| line.starts_with("move\t"));
            moves
                .map(|line| line.rsplit('\t').next().expect("mark").to_owned())
                .collect::<Vec<_>>()
        };
        // Each twice: a cancel leaves the way free for the same move.
        for _ in 0..2 {
            use_with(Some(&one), kept.epic, &pace).expect("back by its folder");
            assert_eq!(marks(), ["-", "-", "-"]);
            let why = why(&["price", "--run", &run]);
            assert!(why.contains("patch use --undo --epic"), "{why}");
            let cancelled = undo(&kept).expect("cancelled");
            assert!(cancelled.contains(&format!("cancelled\t{}", kept.epic)));
            assert_eq!(marks(), ["-", "-"]);
        }
        let run = go(&one, "four").display().to_string();
        let printed = undo(&kept).expect("back to the second copy");
        let moved = format!("moved\t{}\t{}\t{}", kept.epic, one.display(), two.display());
        assert!(printed.contains(&moved), "{printed:?}");
        assert_eq!(marks(), ["undo", "-", "-", "-"]);
        assert_eq!(undo(&kept), Ok(printed));
        let why = why(&["price", "--run", &run]);
        assert!(why.contains(&format!("patch use '{}'", one.display())));
        let cancelled = use_with(Some(&one), kept.epic, &pace).expect("cancelled");
        assert!(cancelled.contains(&format!("cancelled\t{}", kept.epic)));
        assert_eq!(marks(), ["-", "-", "-"]);
        assert!(is_session(&kept.start(&one).expect("stays"), 5));
    }

    #[test]
    fn a_bare_number_moves_nothing() {
        for folder in [None, Some(Path::new("/x"))] {
            for bare in ["9", "#9", "&9", "app#9"] {
                let moved = use_with(folder, bare, &Pace::fake(0));
                says(moved, "is no full reference");
            }
        }
        // Blanks around a number make no reference of it, where the checkout
        // would resolve it.
        let kept = Kept::new(ForgeKind::GitHub);
        put(
            &kept.scratch,
            "tools-config.toml",
            "[larch-epics]\nepic_repo = \"acme/planning\"\nepic_group_url = \"https://gitlab.example.com/groups/acme/tools\"\n",
        );
        set_test_checkout(Some((kept.scratch, None)));
        assert_eq!(normalize_epic(" #7"), Ok("acme/planning#7".to_owned()));
        for folder in [None, Some(Path::new("/x"))] {
            for bare in [" &7", "&7 ", "\t&7", " #7", " 7 "] {
                let moved = use_with(folder, bare, &Pace::fake(0));
                says(moved, "is no full reference");
            }
        }
        set_test_checkout(None);
    }
}
