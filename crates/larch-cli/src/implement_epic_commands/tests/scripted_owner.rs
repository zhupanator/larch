//! A scripted protocol-2 owner (#9207 acceptances 4 and 5) on both fake
//! forges: it follows `references/v2/owner.md` in order, each step through
//! the verbs as their command lines, the owner's judgment played by the
//! test. A clone made by `clone` from a local bare repository, a fake Codex
//! and a fake Sonnet stand in for the forge's git and the panel; each long
//! command runs inline, where an owner would run it as a `bgjob` job.
#[cfg(test)]
mod scripted_owner_tests {
    use super::super::{World, check, names, review_cli::review_cli_tests::programs::Programs};
    use crate::implement_epic_commands::{
        ImplementEpicCommand, Outcome, ReviewCliArgs, SortFindingsArgs, Verb, dispatch,
        fixing::await_file_paced,
        programs::with_test_programs,
        review_cli::{
            CallSetup,
            panel::{in_turn, review_panel},
            review_cli,
            sorting::sort_findings,
        },
        round_files::is_counted,
        steps,
    };
    use clap::Parser;

    /// Each case on both forges.
    macro_rules! on_both {
        ($($github:ident $gitlab:ident $case:ident;)*) => {$(
            #[test]
            fn $github() {
                $case(ForgeKind::GitHub);
            }

            #[test]
            fn $gitlab() {
                $case(ForgeKind::GitLab);
            }
        )*};
    }

    /// Each case on GitHub alone: what a forge decides in it, like green CI, is
    /// shown on both by a case of [`on_both`].
    macro_rules! on_github {
        ($($github:ident $case:ident;)*) => {$(
            #[test]
            fn $github() {
                $case(ForgeKind::GitHub);
            }
        )*};
    }
    mod advanced;
    mod checked;
    mod clean_first;
    mod first_job;
    mod programs;
    mod transferring;
    mod with_real_programs;
    use first_job::Jobs;

    use larch_core::{
        ChildEnvironment,
        implement_epic::{
            brief::NextPhase,
            ci::Conclusion,
            forge::{Branch, ForgeKind},
            panel_pins::PanelPins,
            settings::{Settings, cli_limits},
            table::{StateTable, Step, StepKind, StepState},
        },
    };
    use larch_test_support::{FakePipeline, StoredGit, prepared};
    use serde_json::json;
    use std::fmt::Write as _;
    use std::{
        ffi::OsString,
        fs,
        path::{Path, PathBuf},
        sync::Arc,
    };

    const ROOT: &str = "/plugins/larch/59.0.0";
    const THREAD: &str = "0199a213-81c0-7800-8aa1-bbab2a035a53";
    const CHAT: &str = "62455177-16ee-4324-b2cf-32e9af7a640a";
    const SESSION: &str = "4d3c2b1a-0f9e-4d8c-a7b6-5a4b3c2d1e0f";

    /// One command line of `implement-epic`.
    #[derive(Parser)]
    struct Line {
        #[command(subcommand)]
        verb: ImplementEpicCommand,
    }

    fn git(dir: &Path, arguments: &[&str]) -> String {
        let owner = ["-c", "user.name=Owner", "-c", "user.email=owner@test"];
        larch_test_support::git(dir, &[&owner, arguments].concat())
    }

    /// The bare repository that the app is served from.
    fn served() -> PathBuf {
        let (folder, ()) = prepared("served", |at| {
            StoredGit::Refs
                .unpack("repo", &at.join("repo"), at)
                .expect("fixture");
            git(at, &["clone", "--quiet", "--bare", "repo", "served.git"]);
        });
        folder.path().join("served.git")
    }

    fn references(name: &str) -> String {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../skills/implement-epic/references")
            .join(name)
            .display()
            .to_string()
    }

    /// A protocol-2 run whose new step `s1` is on issue `<app>#5`, the app
    /// served from a bare repository, with a fake Codex and Sonnet on the
    /// calls' `PATH` and the session's transcripts where `context` reads.
    struct Owner {
        world: World,
        kind: ForgeKind,
        bin: PathBuf,
        programs: Arc<Programs>,
        /// Whether larch's git and the CLIs are started.
        real: bool,
        /// Whether it runs the repo's checks before its first push. They are the
        /// same for each owner.
        checks: bool,
        transcripts: PathBuf,
        run: String,
        dir: PathBuf,
        pr: String,
        /// `review-first`'s jobs, which run inline.
        jobs: Jobs,
    }

    impl Owner {
        /// larch's git and the CLIs are answered in this process.
        fn new(kind: ForgeKind) -> Self {
            Self::with(kind, false)
        }

        /// larch's git is the installed one, and the CLIs are scripts.
        fn real(kind: ForgeKind) -> Self {
            Self::with(kind, true)
        }

        fn with(kind: ForgeKind, real: bool) -> Self {
            let n = names(kind);
            let world = World::new(kind, n.epic);
            world.keep_installation();
            let bare = served();
            world.forge.add_project(n.app);
            world
                .forge
                .state()
                .settings
                .get_mut(n.app)
                .expect("project")
                .clone_url = bare.display().to_string();
            world.forge.add_issue(n.epic, "[EPIC] Ship it", "Plan.\n");
            world
                .forge
                .add_issue(&format!("{}#5", n.app), "Do it", "Make X.");
            world.run.write("protocol", "2\n").expect("protocol");
            world
                .run
                .save_table(&StateTable::new(vec![Step::new(
                    "s1",
                    StepKind::Issue,
                    Some(&format!("{}#5", n.app)),
                )]))
                .expect("table");
            world.run.write("running", "s1\n").expect("running");
            let transcript = world.claude_session(SESSION);
            world
                .run
                .write("transcript", &format!("{}\n", transcript.display()))
                .expect("transcript");
            let transcripts = transcript.with_extension("").join("subagents");
            let bin = world.scratch().join("bin");
            let run = world.run.dir.display().to_string();
            let dir = world.run.step_dir("s1").expect("step dir");
            let pr = format!("{}{}7", n.app, n.change);
            let owner = Self {
                world,
                kind,
                bin,
                programs: programs::programs(real),
                real,
                checks: real,
                transcripts,
                run,
                dir,
                pr,
                jobs: Jobs::default(),
            };
            owner.fake_codex();
            owner.context(1_000);
            owner
        }

        fn at(&self, name: &str) -> String {
            self.dir.join(name).display().to_string()
        }

        fn read(&self, name: &str) -> String {
            fs::read_to_string(self.dir.join(name))
                .unwrap_or_else(|error| panic!("{name}: {error}"))
        }

        /// Write a file of the step directory, as the owner's heredoc does.
        fn write(&self, name: &str, text: &str) {
            fs::write(self.dir.join(name), text).expect(name);
        }

        /// The owner's last request read `tokens`.
        fn context(&self, tokens: u64) {
            fs::create_dir_all(&self.transcripts).expect("subagents");
            let request = json!({
                "type": "assistant",
                "timestamp": "2026-01-02T00:00:00Z",
                "message": {
                    "id": format!("m-{tokens}"),
                    "model": "claude-opus-5-5",
                    "content": [],
                    "usage": {"input_tokens": tokens, "output_tokens": 10},
                },
            });
            fs::write(
                self.transcripts.join("agent-o1.jsonl"),
                format!("{request}\n"),
            )
            .expect("agent");
            fs::write(
                self.transcripts.join("agent-o1.meta.json"),
                json!({ "description": "s1 own", "parentAgentId": "sa" }).to_string(),
            )
            .expect("meta");
            // The run's session agent, which started the owner (#9444).
            fs::write(
                self.transcripts.join("agent-sa.meta.json"),
                json!({ "description": "session 1" }).to_string(),
            )
            .expect("session meta");
        }

        /// A fake Codex answering `<bin>/codex.answer` between the markers.
        fn fake_codex(&self) {
            fs::create_dir_all(&self.bin).expect("bin");
            if !self.real {
                programs::plain(&self.programs, &self.bin);
                return;
            }
            let script = r#"#!/bin/sh
cat > /dev/null
while [ $# -gt 0 ]; do [ "$1" = --output-last-message ] && out="$2"; shift; done
cp 'ANSWER' "$out"
echo '{"type":"thread.started","thread_id":"THREAD"}'
echo '{"type":"turn.completed","usage":{"input_tokens":10,"cached_input_tokens":4,"output_tokens":3}}'
"#
            .replace("ANSWER", &self.bin.join("codex.answer").display().to_string())
            .replace("THREAD", THREAD);
            let path = self.bin.join("codex");
            larch_test_support::write_program(&path, &script);
        }

        /// Codex's next answer is `text`.
        fn codex_says(&self, text: &str) {
            fs::write(
                self.bin.join("codex.answer"),
                format!("<<<IMPLEMENT-EPIC-ANSWER\n{text}\nIMPLEMENT-EPIC-ANSWER>>>\n"),
            )
            .expect("answer");
        }

        /// A fake Claude whose session answers `text`.
        fn sonnet_says(&self, text: &str) {
            let result = json!({"type": "result", "subtype": "success", "is_error": false,
                "result": format!("<<<IMPLEMENT-EPIC-ANSWER\n{text}\nIMPLEMENT-EPIC-ANSWER>>>"),
                "session_id": CHAT,
                "usage": {"input_tokens": 100_000, "output_tokens": 10_000}});
            let answer = self.bin.join("sonnet.json");
            fs::write(&answer, result.to_string()).expect("sonnet answer");
            // Opus is the judge, which keeps two of the round's claims,
            // files the third and discards the fourth.
            let judged = json!({"type": "result", "subtype": "success", "is_error": false,
                "result": "B001 | KEEP | harm | x.txt:1\nB002 | KEEP | ordinary | x.txt:1\nB003 | FILE | older | y.txt:1\nB004 | DISCARD | minor | y.txt:2",
                "session_id": CHAT,
                "usage": {"input_tokens": 20_000, "output_tokens": 1_000}});
            let judge = self.bin.join("opus.json");
            fs::write(&judge, judged.to_string()).expect("the judge's answer");
            if !self.real {
                return;
            }
            let script = format!(
                "#!/bin/sh\ncat > /dev/null\ncase \"$*\" in *claude-opus-*) cat '{}' ;; *) cat '{}' ;; esac\n",
                judge.display(),
                answer.display()
            );
            let path = self.bin.join("claude");
            larch_test_support::write_program(&path, &script);
        }

        /// `call` with the fake CLIs.
        fn with_clis(&self, call: impl FnOnce(&CallSetup<'_>) -> Verb) -> Verb {
            let limits = cli_limits(|_| None).expect("limits");
            let path = format!("{}:/usr/bin:/bin", self.bin.display());
            let environment = [(ChildEnvironment::Path, OsString::from(path))];
            let pins = PanelPins::shipped().expect("pins");
            call(&CallSetup {
                runner: &*self.programs,
                pins: &pins,
                limits: &limits,
                environment: &environment,
                codex_env_key: false,
                codex_route: larch_core::accounts::AccountRoute::Login,
                account: None,
            })
        }

        fn review_cli(&self, call: &ReviewCliArgs) -> Verb {
            self.with_clis(|setup| {
                super::super::block_on(review_cli(
                    self.world.dyn_forge(),
                    &self.world.run,
                    call,
                    setup,
                    std::future::pending(),
                ))
            })
        }

        fn sorted(&self, sort: &SortFindingsArgs) -> Verb {
            self.with_clis(|setup| {
                super::super::block_on(sort_findings(
                    self.world.dyn_forge(),
                    &self.world.run,
                    sort,
                    (setup, &|_| Ok(())),
                    std::future::pending(),
                ))
            })
        }

        /// Run one command line: `brief` with the plugin root, a reviewer's or
        /// the judge's call with the fake CLIs, every other verb as the binary dispatches it.
        fn verb(&self, argv: &[&str]) -> Outcome {
            let line =
                Line::try_parse_from(std::iter::once("implement-epic").chain(argv.iter().copied()))
                    .unwrap_or_else(|error| panic!("{argv:?}: {error}"));
            let call =
                || match line.verb {
                    ImplementEpicCommand::Brief(brief) => steps::brief_at(&brief, Some(ROOT)),
                    ImplementEpicCommand::ReviewFirst(first) => self.review_first(&first),
                    ImplementEpicCommand::ReviewCli(call) => self.review_cli(&call),
                    ImplementEpicCommand::ReviewPanel(panel) => review_panel(
                        &panel,
                        |args, dir, parts| in_turn(|call| self.review_cli(call), args, dir, parts),
                        |sort| self.sorted(sort),
                    ),
                    ImplementEpicCommand::AwaitFile(wait) => super::super::block_on(
                        await_file_paced(&wait, &self.world.pace, &Settings::default(), || {}),
                    ),
                    verb => dispatch(verb),
                };
            let result = with_test_programs(self.programs.clone(), call);
            result.unwrap_or_else(|error| panic!("{argv:?}: {error}"))
        }

        /// [`Owner::verb`], which must exit 0.
        fn ok(&self, argv: &[&str]) -> Vec<String> {
            let outcome = self.verb(argv);
            assert_eq!(outcome.code, 0, "{argv:?}: {:?}", outcome.lines);
            outcome.lines
        }

        /// [`Owner::ok`] of a verb of the step: `--run` and `--step` added.
        fn s1(&self, verb: &str, rest: &[&str]) -> Vec<String> {
            let mut argv = vec![verb, "--run", &self.run, "--step", "s1"];
            argv.extend_from_slice(rest);
            self.ok(&argv)
        }

        fn log(&self, phase: &str, text: &str) {
            self.ok(&[
                "log", "--run", &self.run, "--step", "s1", "--phase", phase, "--text", text,
            ]);
        }

        /// `context` for the step: its verdict.
        fn read_context(&self) -> String {
            let lines = self.ok(&["context", "--run", &self.run, "--step", "s1"]);
            lines[0].split(' ').next().expect("verdict").to_owned()
        }

        fn post(&self, file: &str) {
            assert_eq!(
                self.ok(&[
                    "round-post",
                    "--run",
                    &self.run,
                    "--step",
                    "s1",
                    "--file",
                    file,
                    "--pr",
                    &self.pr,
                ]),
                [format!("posted {} {file}", self.pr)]
            );
        }

        /// A reviewer's clone of the step's PR.
        fn reviewer_clone(&self) -> String {
            let lines = self.ok(&[
                "clone", "--run", &self.run, "--step", "s1", "--prs", &self.pr,
            ]);
            lines[0].split('\t').nth(1).expect("dir").to_owned()
        }

        /// Push the clone's branch, and give the PR its new head with CI
        /// green there.
        fn push(&self, clone: &Path, what: &str) -> String {
            git(clone, &["push", "--quiet", "origin", "HEAD"]);
            let head = git(clone, &["rev-parse", "HEAD"]);
            let project = names(self.kind).app;
            let mut state = self.world.forge.state();
            if let Some(change) = state.changes.get_mut(&self.pr) {
                change.head.clone_from(&head);
            }
            state.contents.insert(
                format!("{project}:{head}:.gitlab-ci.yml"),
                b"test: {}".to_vec(),
            );
            drop(state);
            self.world.forge.script_checks(
                project,
                &head,
                vec![vec![check("test", Conclusion::Success)]],
            );
            let iid = self.pr.rsplit_once(['#', '!']).map_or("", |(_, iid)| iid);
            self.world.forge.set_head_pipeline(
                &self.pr,
                &head[..8],
                FakePipeline {
                    change: self.pr.clone(),
                    project: project.to_owned(),
                    sha: Some(head.clone()),
                    git_ref: format!("refs/merge-requests/{iid}/head"),
                    seconds: Some(60),
                    ..FakePipeline::default()
                },
            );
            self.log("note", &format!("pushed {head}: {what}"));
            head
        }

        /// Commit `file` with `text` in `clone`.
        fn commit(clone: &Path, file: &str, text: &str, message: &str) {
            fs::write(clone.join(file), text).expect("file");
            git(clone, &["add", "--", file]);
            git(clone, &["commit", "--quiet", "-m", message]);
        }

        /// Step 2: the pipeline at `head`, green.
        fn pipeline(&self, head: &str) {
            self.log("wait", &format!("{} {head}", self.pr));
            let waited = self.ok(&[
                "ci-wait", "--run", &self.run, "--pr", &self.pr, "--head", head,
            ]);
            assert!(waited[0].starts_with("green "), "{waited:?}");
            self.log("pipeline", &format!("{} {head}", waited[0]));
        }

        /// Every counted round file of the step directory is a comment on
        /// the PR.
        fn every_round_file_posted(&self) {
            let bodies: Vec<String> = self.world.forge.state().changes[&self.pr]
                .comments
                .iter()
                .map(|comment| comment.body.clone())
                .collect();
            let mut counted: Vec<String> = fs::read_dir(&self.dir)
                .expect("dir")
                .flatten()
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .filter(|name| is_counted(name))
                .collect();
            counted.sort();
            assert!(counted.len() > 8, "{counted:?}");
            for name in counted {
                let text = self.read(&name);
                assert!(
                    bodies
                        .iter()
                        .any(|body| body.contains(&name) && body.contains(text.trim_end())),
                    "{name} not posted"
                );
            }
        }
    }

    /// The last line of a call's output.
    fn last(lines: &[String]) -> &str {
        lines.last().map_or("", String::as_str)
    }

    /// The session agent's brief and start, then step 1 of the brief:
    /// implement in a clone at the default branch, push, open the PR.
    /// Returns the owner's clone and the PR's head.
    fn implement(owner: &Owner) -> (PathBuf, String) {
        let template = references("v2/owner.md");
        let brief = owner.s1("brief", &["--role", "owner", "--template", &template]);
        assert_eq!(brief[1], "description s1 own");
        let text = fs::read_to_string(brief[0].strip_prefix("brief ").expect("brief"))
            .expect("brief file");
        let start = "**Start**: New step: start at the default branch.";
        assert!(text.contains(start), "{text}");
        // The session agent starts the step: `doing`, with no PR yet.
        owner.ok(&["step", "--run", &owner.run, "start", "s1"]);

        let cloned = owner.s1("clone", &[]);
        let clone = PathBuf::from(cloned[0].split('\t').nth(1).expect("dir"));
        git(&clone, &["checkout", "--quiet", "-b", "5-make-x"]);
        Owner::add_checks(&clone);
        Owner::commit(&clone, "x.txt", "X\n", "Make X (part of #5)");
        if owner.checks {
            owner.checks_before_push(&clone);
        }
        let base = git(&clone, &["rev-parse", "HEAD~1"]);
        let head = git(&clone, &["rev-parse", "HEAD"]);
        // The PR, as `pr create` opens it; its description closes the issue.
        owner.world.forge.add_change(&owner.pr, "5-make-x", &head);
        let mut state = owner.world.forge.state();
        let change = state.changes.get_mut(&owner.pr).expect("pr");
        change.merge_base = Some(base.clone());
        "Make X".clone_into(&mut change.title);
        "Closes #5.\n\n## What is left\n\nnone\n".clone_into(&mut change.description);
        state.branches.insert(
            format!("{}:main", owner.pr.rsplit_once(['#', '!']).expect("a PR").0),
            Branch {
                head: base,
                protected: true,
                default: true,
            },
        );
        drop(state);
        let head = owner.push(&clone, "make X");
        assert_eq!(owner.read_context(), "go-on");
        (clone, head)
    }

    /// Step 4's first review at `head` by `review-first` alone, Codex finding
    /// four things and Sonnet one of them. Two are left to settle; the filed
    /// and the discarded one need nothing up to the landing.
    fn first_review(owner: &Owner, head: &str) {
        owner.codex_says(&format!(
            "heads: {head}\n## 1. blocking: X loses its last line\nx.txt:1\n## 2. not blocking: name it Y\nx.txt:1\n## 3. blocking: an old leak\ny.txt:1\n## 4. blocking: a wish\ny.txt:2\nblocking: 3   not blocking: 1"
        ));
        owner.sonnet_says(&format!(
            "heads: {head}\n## 1. an old leak\ny.txt:1\nfindings: 1"
        ));
        let started = owner.s1("review-first", &["--prs", &owner.pr]);
        assert!(started.contains(&"review 1 of 3".to_owned()), "{started:?}");
        assert!(
            last(&started).starts_with("wait first-1-1\t"),
            "{started:?}"
        );
        // The one wait it names, then the same command again.
        let lines = owner.s1("review-first", &[]);
        assert_eq!(
            last(&lines),
            "answered 1 ran codex,sonnet failed -",
            "{lines:?}"
        );
        let left: Vec<&String> = lines
            .iter()
            .filter(|line| line.starts_with("## "))
            .collect();
        assert_eq!(
            left,
            [
                "## codex-1: blocking: X loses its last line",
                "## codex-2: blocking: name it Y"
            ]
        );
        assert!(
            owner
                .read("sort-1.md")
                .contains("raised B003: codex-3, sonnet-1\n")
        );
    }

    /// Triage of round 1 at `head` (finding 1 accepted, 2 contested), the
    /// discussion of the contested item, and the compiled list.
    fn triage_to_compiled(owner: &Owner, head: &str) {
        assert_eq!(owner.read_context(), "go-on");
        owner.write(
            "triage-1.md",
            &format!(
                "heads: {head}\nreviewers: codex sonnet\n## 1. accepted: X loses its last line\nraised: codex-1\nseverity: blocking\nfix 1a (codex-1): keep the last line\nwhy: it drops a line\n## 2. contested: name it Y\nraised: codex-2\nseverity: not blocking\nfix 2a (codex-2): rename X to Y\nwhy: X is the issue's word\n"
            ),
        );
        owner.post("triage-1.md");
        let dir = owner.dir.display().to_string();
        let due = owner.ok(&["settle", "--dir", &dir, "--round", "1"]);
        assert_eq!(last(&due), "due discuss 1", "{due:?}");

        // The thread posted, the owner's vote before the panel's.
        owner.write(
            "discuss-1-1.md",
            "## 2. name it Y\nfix 2a (codex-2): rename X to Y\n> owner, triage: X is the issue's word\n",
        );
        owner.post("discuss-1-1.md");
        owner.write(
            "vote-1-1-owner.md",
            &format!("heads: {head}\n## 2. drop: X is the issue's word\nseverity: not blocking\n"),
        );
        owner.post("vote-1-1-owner.md");
        let ballot = format!(
            "heads: {head}\n## 2. drop: the issue says X\nseverity: not blocking\nkeep: 0   drop: 1   amend: 0"
        );
        owner.codex_says(&ballot);
        owner.sonnet_says(&ballot);
        let template = references("v2/discuss.md");
        let prs = format!("prs={}", owner.pr);
        let thread = owner.at("discuss-1-1.md");
        for cli in ["codex", "sonnet"] {
            let printed = owner.s1(
                "brief",
                &[
                    "--role",
                    "discuss",
                    "--reviewer",
                    cli,
                    "--number",
                    "1",
                    "--template",
                    &template,
                    "--set",
                    &prs,
                ],
            );
            let brief = printed[0].strip_prefix("brief ").expect("brief");
            let clone = owner.reviewer_clone();
            let lines = owner.s1(
                "review-cli",
                &[
                    "--cli",
                    cli,
                    "--role",
                    "discuss",
                    "--round",
                    "1-1",
                    "--attempt",
                    "1",
                    "--brief",
                    brief,
                    "--clone",
                    &clone,
                    "--prs",
                    &owner.pr,
                    "--thread",
                    &thread,
                    "--post",
                    &owner.pr,
                ],
            );
            assert_eq!(
                last(&lines),
                format!("wrote vote-1-1-{cli}.md"),
                "{lines:?}"
            );
        }
        owner.log("discuss", "1-1 parties owner,codex,sonnet");
        let settled = owner.ok(&["settle", "--dir", &dir, "--round", "1"]);
        assert_eq!(last(&settled), "due compile", "{settled:?}");

        // The compiled list: finding 1 kept, 2 dropped.
        owner.write(
            "findings-1.md",
            &format!(
                "heads: {head}\n## 1. blocking: X loses its last line\nx.txt:1\nit drops a line\nFix 1a: keep the last line\nsettled: accepted\n"
            ),
        );
        let checked = owner.ok(&[
            "check-worker",
            "--kind",
            "compiled",
            "--dir",
            &dir,
            "--round",
            "1",
        ]);
        assert_eq!(last(&checked), "findings-1.md: 1 blocking, 0 not blocking");
        owner.post("findings-1.md");
    }

    /// The step from its start to its first review's compiled list, as the
    /// brief orders it: implement, pipeline, risk and panel, the panel's
    /// review, triage with one contested item, its discussion, and the
    /// compiled list. Returns the owner's clone and the reviewed head.
    fn to_the_compiled_list(owner: &Owner) -> (PathBuf, String) {
        let (clone, head) = implement(owner);
        owner.pipeline(&head);
        assert_eq!(owner.read_context(), "go-on");
        assert_eq!(owner.s1("panel", &[]), ["panel codex sonnet"]);
        first_review(owner, &head);
        triage_to_compiled(owner, &head);
        (clone, head)
    }

    /// The check of round 1's fix at `head`, from `before`, by Codex, which
    /// raised the finding; the check's list written and posted.
    fn check_the_fix(owner: &Owner, before: &str, head: &str) {
        let reserved = owner.s1("round-review", &["--prs", &owner.pr]);
        assert!(reserved.ends_with(&["review 2 of 3".to_owned(), "round 2".to_owned()]));
        let dir = owner.dir.display().to_string();
        let plan = owner.ok(&[
            "checks", "plan", "--dir", &dir, "--round", "1", "codex", "sonnet",
        ]);
        assert_eq!(plan, ["codex 1"]);
        let template = references("v2/check.md");
        let prs = format!("prs={}", owner.pr);
        let printed = owner.s1(
            "brief",
            &[
                "--role",
                "check",
                "--reviewer",
                "codex",
                "--number",
                "1",
                "--template",
                &template,
                "--set",
                &prs,
            ],
        );
        let brief = printed[0].strip_prefix("brief ").expect("brief");
        let clone = owner.reviewer_clone();
        owner.codex_says(&format!(
            "heads: {head}\nsettled: 1\nlater: none\nblocking: 0   not blocking: 0"
        ));
        let (findings, answers) = (owner.at("findings-1.md"), owner.at("answers-1.md"));
        let lines = owner.s1(
            "review-panel",
            &[
                "--role",
                "check",
                "--round",
                "2",
                "--call",
                "codex:1",
                brief,
                &clone,
                "--prs",
                &owner.pr,
                "--findings",
                &findings,
                "--answers",
                &answers,
                "--before",
                before,
            ],
        );
        assert_eq!(last(&lines), "answered 2 ran codex failed -", "{lines:?}");
        let merged = owner.ok(&[
            "checks", "merge", "--dir", &dir, "--round", "1", "--into", "2", "codex",
        ]);
        assert_eq!(
            merged,
            ["wrote findings-2.md", "blocking: 0   not blocking: 0"]
        );
        owner.post("findings-2.md");
        // Each round's line is the command's own (#9800).
        assert_eq!(
            owner.review_lines(),
            ["1 ran codex,sonnet failed -", "2 ran codex failed -"]
        );
    }

    /// Write the hand-back of the step's end, rule 21's keys in order, each
    /// `-` unless `values` gives it.
    fn handback(owner: &Owner, verdict: &str, values: &[(&str, &str)]) -> String {
        let mut text = String::new();
        for key in [
            "step",
            "verdict",
            "mr",
            "head",
            "merged",
            "landing",
            "approvals",
            "done_by",
            "red_after",
            "risk",
            "reviewers",
            "contested",
            "settled",
            "rounds",
            "blocking",
            "other",
            "capped",
            "decided_alone",
            "escalate",
            "found",
            "next",
            "left",
        ] {
            let value = match key {
                "step" => "s1",
                "verdict" => verdict,
                _ => values
                    .iter()
                    .find(|(name, _)| *name == key)
                    .map_or("-", |(_, value)| *value),
            };
            let _ = writeln!(text, "{key}: {value}");
        }
        assert!(text.lines().count() <= 25, "{text}");
        owner.write("handback.md", &text);
        text
    }

    /// The counts every hand-back of this step carries after round 1.
    const COUNTS: [(&str, &str); 10] = [
        ("red_after", "0"),
        ("risk", "-"),
        ("contested", "1"),
        ("settled", "accepted 1 agreed 0 majority 0 tie 0 dropped 1"),
        ("blocking", "1"),
        ("other", "0"),
        ("capped", "0"),
        ("decided_alone", "0"),
        ("escalate", "none"),
        ("found", "none"),
    ];

    /// Step 5: the owner lands at `head` and hands back `merged`.
    fn land_and_hand_back(owner: &Owner, head: &str) {
        let agreed = format!("{head} rounds 2 blocking 1 other 0 capped 0 decided_alone 0");
        owner.log("agreed", &agreed);
        let landed = owner.s1("land", &["--prs", &owner.pr, "--heads", head]);
        let landing = last(&landed);
        assert!(landing.starts_with("merged"), "{landed:?}");
        let merge = owner.world.forge.state().changes[&owner.pr]
            .merge_commit
            .clone()
            .expect("merged");
        // The landing merged: the step's clones go before the hand-back.
        let clones = owner
            .world
            .run
            .step_dir("s1")
            .expect("step dir")
            .join("clones");
        assert!(fs::read_dir(&clones).expect("clones").next().is_some());
        let cleaned = owner.s1("clean", &["--prs", &owner.pr]);
        assert_eq!(
            last(&cleaned).split(' ').take(2).collect::<Vec<_>>(),
            ["freed", "s1"],
            "{cleaned:?}"
        );
        assert!(
            fs::read_dir(&clones).expect("clones").next().is_none(),
            "{cleaned:?}"
        );
        assert!(
            cleaned.iter().any(|line| line.starts_with("removed "))
                && !cleaned
                    .iter()
                    .any(|line| line.starts_with("busy ") || line.starts_with("kept ")),
            "{cleaned:?}"
        );
        let approvals: Vec<String> = landed
            .iter()
            .filter(|line| line.starts_with("approvals"))
            .map(|line| line.replace('\t', "|"))
            .collect();
        let approvals = if approvals.is_empty() {
            "none".to_owned()
        } else {
            approvals.join("\n")
        };
        let mut values = vec![
            ("mr", owner.pr.as_str()),
            ("head", head),
            ("merged", &merge),
            ("landing", landing),
            ("approvals", &approvals),
            ("reviewers", "review 1 codex sonnet; check 2 codex"),
            ("rounds", "2"),
            ("left", "none"),
        ];
        values.extend(COUNTS);
        handback(owner, "merged", &values);
        let recorded = owner.s1("record", &[]);
        assert_eq!(last(&recorded), "next merged", "{recorded:?}");
        let table = owner.world.run.table().expect("table");
        assert_eq!(table.get("s1").expect("s1").state, StepState::Merged);
    }

    /// `table`'s figures by reviewer (#9990). Codex's login costs nothing, and
    /// Sonnet's review costs 100,000 x $2 + 10,000 x $10 a million, $0.30. The
    /// judge's call costs 20,000 x $4 + 1,000 x $20 a million, $0.10: a fourth
    /// for each claim, and the filed one's shared by its two finders.
    fn findings_measured(owner: &Owner) {
        let lines = owner.ok(&["table", "--run", &owner.run]);
        let rows: Vec<Vec<&str>> = lines
            .iter()
            .filter(|line| line.starts_with("review ") || line.starts_with("check "))
            .map(|line| line.split_whitespace().collect())
            .collect();
        // Claims, keep, file, discard, unfiltered, survivors, unfiltered
        // confirmed, survivors a claim, dollars, sorting, dollars a survivor.
        let want = [
            "review codex 4 2 1 1 0 1 0 0.25 0.00 0.09 0.09",
            "review sonnet 1 0 1 0 0 0 0 0.00 0.30 0.01 -",
            "review panel 4 2 1 1 0 1 0 0.25 0.30 0.10 0.40",
            "check codex 0 0 0 0 0 0 0 - 0.00 0.00 -",
            "check panel 0 0 0 0 0 0 0 - 0.00 0.00 -",
        ]
        .map(|row| row.split(' ').collect::<Vec<_>>());
        assert_eq!(rows, want, "{lines:#?}");
    }

    /// A step past its first review, its one fix and that fix's check, and its
    /// PR's head.
    fn a_checked_step(owner: Owner) -> (Owner, String) {
        let (clone, before) = to_the_compiled_list(&owner);

        // One fix round, made by the owner, then its pipeline and check.
        assert_eq!(owner.read_context(), "go-on");
        Owner::commit(
            &clone,
            "x.txt",
            "X\nlast\n",
            "Keep X's last line (part of #5)",
        );
        let head = owner.push(&clone, "keep the last line");
        owner.write("answers-1.md", &format!("## 1. fixed in {}\n", &head[..12]));
        let (answers, findings) = (owner.at("answers-1.md"), owner.at("findings-1.md"));
        owner.s1(
            "check-worker",
            &[
                "--kind",
                "answers",
                "--file",
                &answers,
                "--fixed",
                "1",
                "--disputed",
                "0",
                "--later",
                "0",
                "--findings",
                &findings,
            ],
        );
        owner.post("answers-1.md");
        owner.pipeline(&head);
        check_the_fix(&owner, &before, &head);
        (owner, head)
    }

    // Acceptance 4: the whole step, landed by its owner, every round file
    // on the PR.
    fn a_step_to_its_landing(owner: Owner) {
        let (owner, head) = a_checked_step(owner);
        land_and_hand_back(&owner, &head);
        owner.every_round_file_posted();
        findings_measured(&owner);
    }

    // #10081: a later review with nothing left to triage has its two files by
    // the command that ran it, so its owner lands with nothing more to write;
    // one with a finding left has neither and can't land.
    fn a_later_review(kind: ForgeKind, clean: bool) {
        let (owner, head) = a_checked_step(Owner::new(kind));
        let answer = if clean {
            format!("heads: {head}\nread: x.txt\nresult: none\nfindings: 0")
        } else {
            format!(
                "heads: {head}\nread: x.txt\n## 1. X is wrong\nx.txt:1\nwhy\nFix: it\nfindings: 1"
            )
        };
        owner.codex_says(&answer);
        owner.sonnet_says(&format!(
            "heads: {head}\nread: x.txt\nresult: none\nfindings: 0"
        ));
        let judged = json!({"type": "result", "subtype": "success", "is_error": false,
            "result": "B001 | KEEP | harm | x.txt:1", "session_id": CHAT,
            "usage": {"input_tokens": 1, "output_tokens": 1}});
        fs::write(owner.bin.join("opus.json"), judged.to_string()).expect("the judge's answer");

        let round = owner.s1("round-review", &["--prs", &owner.pr]);
        assert!(round.contains(&"round 3".to_owned()), "not round 3");
        let brief = owner.at("later-brief");
        fs::write(&brief, "Review the PR.\n").expect("brief");
        let (one, two) = (owner.reviewer_clone(), owner.reviewer_clone());
        let lines = owner.s1(
            "review-panel",
            &[
                "--role", "review", "--round", "3", "--prs", &owner.pr, "--call", "codex", &brief,
                &one, "--call", "sonnet", &brief, &two,
            ],
        );
        assert!(
            last(&lines) == "answered 3 ran codex,sonnet failed -",
            "the panel did not answer round 3 in full"
        );
        for name in ["triage-3.md", "findings-3.md"] {
            assert_eq!(Path::new(&owner.at(name)).is_file(), clean, "{name}");
        }
        let landed = owner.verb(&[
            "land",
            "--run",
            &owner.world.run.dir.display().to_string(),
            "--step",
            "s1",
            "--prs",
            &owner.pr,
            "--heads",
            &head,
        ]);
        let word = if clean { "merged" } else { "blocked" };
        assert!(last(&landed.lines).starts_with(word), "land: not {word}");
        if clean {
            owner.every_round_file_posted();
        }
    }

    #[test]
    fn a_clean_later_review_lands_with_nothing_more_to_write_on_github() {
        a_later_review(ForgeKind::GitHub, true);
    }

    #[test]
    fn a_clean_later_review_lands_with_nothing_more_to_write_on_gitlab() {
        a_later_review(ForgeKind::GitLab, true);
    }

    #[test]
    fn a_later_review_with_a_finding_left_does_not_land() {
        a_later_review(ForgeKind::GitHub, false);
    }

    #[test]
    fn a_scripted_owner_lands_its_step_on_gitlab() {
        a_step_to_its_landing(Owner::new(ForgeKind::GitLab));
    }

    /// Past the fixer limit at round 1's fix: the decisions posted, the
    /// fixer's brief, a wait on its file, the fixer's work (played by the
    /// test), and `fixer-check`. Returns the fixer's head.
    fn a_fixers_round(owner: &Owner, own: &Path) -> String {
        owner.context(150_000);
        assert_eq!(owner.read_context(), "fixer");
        owner.write("decisions-1.md", "");
        owner.post("decisions-1.md");
        let template = references("v2/fix.md");
        let prs = format!("prs={}", owner.pr);
        let handed = format!("clone={}", own.display());
        let printed = owner.s1(
            "brief",
            &[
                "--role",
                "fixer",
                "--number",
                "1",
                "--template",
                &template,
                "--set",
                &prs,
                "--set",
                &handed,
            ],
        );
        // Round 1's fixer is `<step> fix`, a later round's `<step> fix <n>`.
        assert_eq!(printed[1], "description s1 fix", "{printed:?}");
        owner.log("start", "s1 fix");
        let file = owner.at("fixer-1.md");
        let waited = owner.s1("await-file", &["--file", &file]);
        assert_eq!(last(&waited), "await: running");
        assert!(!owner.dir.join("handback.md").exists());

        // The fixer: in its owner's clone, the fix pushed, its answers and
        // file.
        let lines = printed.len();
        assert_eq!(lines, 6, "no `clone fresh:` line");
        let brief = fs::read_to_string(printed[0].strip_prefix("brief ").expect("brief"))
            .expect("the brief");
        let brief = super::super::expanded(&brief);
        let clone = fs::canonicalize(own).expect("clone");
        assert!(brief.contains(&format!("in the clone at {}.", clone.display())));
        Owner::commit(
            &clone,
            "x.txt",
            "X\nlast\n",
            "Keep X's last line (part of #5)",
        );
        // Its owner's checks were of an earlier commit.
        assert_eq!(owner.checks_run(), 2);
        owner.checks_before_push(&clone);
        let head = owner.push(&clone, "keep the last line");
        let candidate = owner.at("candidate-answers-1.md");
        owner.write(
            "candidate-answers-1.md",
            &format!("## 1. fixed in {}\n", &head[..12]),
        );
        owner.write(
            "fixer-1.md",
            &format!(
                "round: 1\nhead: {head}\nanswers: {candidate} fixed 1 disputed 0 later 0\nchanged: kept X's last line\nchecks: make rust-check passed; sh lint.sh passed\n"
            ),
        );

        // Its call ended: the file, then its check.
        let waited = owner.s1("await-file", &["--file", &file, "--ended"]);
        assert_eq!(last(&waited), "await: exit 0");
        let checked = owner.s1("fixer-check", &["--round", "1", "--prs", &owner.pr]);
        assert_eq!(checked[1], format!("heads {head}"), "{checked:?}");
        assert!(
            owner
                .read("log.md")
                .contains(&format!(" handback: fix 1 {head} "))
        );
        owner.post("answers-1.md");
        head
    }

    // Acceptance 5: past the fixer limit at the first fix a fixer makes the
    // round's fixes; past the hand-back limit the owner hands back `more`,
    // and the successor's brief starts at the phase named.
    fn a_fixer_then_a_successor(kind: ForgeKind) {
        let mut owner = Owner::new(kind);
        owner.checks = true;
        let (clone, _) = to_the_compiled_list(&owner);
        let head = a_fixers_round(&owner, &clone);
        owner.pipeline(&head);

        // At the check, past the hand-back limit: hand back `more`.
        owner.context(250_000);
        assert_eq!(owner.read_context(), "hand-back");
        let next = "round 1 check: Codex checks finding 1";
        let mut values = vec![
            ("mr", owner.pr.as_str()),
            ("head", &head),
            ("approvals", "none"),
            ("reviewers", "review 1 codex sonnet"),
            ("rounds", "1"),
            ("next", next),
        ];
        values.extend(COUNTS);
        handback(&owner, "more", &values);
        let older = "older 1: file them with found-sorted --step s1";
        assert_eq!(owner.s1("record", &[]), [older, "next more"]);
        // A session that stopped before it filed them records it again.
        let again = owner.s1("record", &[]);
        assert!(again[0].starts_with("replay s1: "), "{again:?}");
        assert_eq!(again[1..], [older]);
        let template = references("v2/owner.md");
        let printed = owner.s1(
            "brief",
            &["--role", "owner", "--template", &template, "--why", "more"],
        );
        let text = fs::read_to_string(printed[0].strip_prefix("brief ").expect("brief"))
            .expect("brief file");
        let start = NextPhase::parse(next).expect("phase").start_line(
            &owner.dir.display().to_string(),
            std::slice::from_ref(&owner.pr),
            std::slice::from_ref(&head),
        );
        // The brief says the round's kind before its number (#9990).
        let (_, tail) = start.split_once(", its ").expect("a round's phase");
        assert!(text.contains("**Start**: The step is in review, at review "));
        assert!(text.contains(&format!("), its {tail}")), "{text}");
    }

    #[test]
    fn past_the_limits_a_fixer_fixes_and_a_successor_goes_on_on_github() {
        a_fixer_then_a_successor(ForgeKind::GitHub);
    }
}
