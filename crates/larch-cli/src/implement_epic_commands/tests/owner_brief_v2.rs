//! Protocol 2's owner brief (#9207): `brief --role owner` fills
//! `references/v2/owner.md` for a run pinned to protocol 2, every placeholder
//! resolved, and version 58's `references/owner.md` for one pinned to 1, on
//! the version-58 fixture; and every brief under `references/v2/` names only
//! verbs that `larch implement-epic --help` lists. Golden files of each
//! filled owner brief on both fake forges live in
//! `tests/fixtures/implement-epic/v2-briefs/`; `LARCH_WRITE_V2_BRIEFS=1
//! cargo test -p larch-cli --lib brief` in the checkout writes them again.
#[cfg(test)]
mod owner_brief_v2_tests {
    use super::super::{World, lines, names, without_digest, writes_golden_briefs};
    use crate::implement_epic_commands::{
        BriefArgs, ImplementEpicCommand, Run, handles, recording::StateLock,
        replying::jobs_stopped, steps,
    };
    use clap::Subcommand as _;
    use larch_core::implement_epic::{
        brief::{self, Role},
        forge::ForgeKind,
        table::{StateTable, Step, StepKind},
    };
    use std::{
        fs,
        path::{Path, PathBuf},
    };

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];
    const ROOT: &str = "/plugins/larch/59.0.0";

    fn references() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../skills/implement-epic/references")
    }

    fn kind_name(kind: ForgeKind) -> &'static str {
        match kind {
            ForgeKind::GitHub => "github",
            ForgeKind::GitLab => "gitlab",
        }
    }

    fn golden(kind: ForgeKind, name: &str, text: &str) {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/implement-epic/v2-briefs")
            .join(kind_name(kind))
            .join(name);
        if writes_golden_briefs() {
            fs::write(&path, text).expect("golden");
        }
        let want = fs::read_to_string(&path).expect("golden file");
        assert_eq!(text, want, "{}", path.display());
    }

    fn owner_args(run: &Run, step: &str, why: Option<&str>) -> BriefArgs {
        BriefArgs {
            run: run.dir.clone(),
            step: step.to_owned(),
            work: None,
            role: "owner".to_owned(),
            template: references().join("owner.md"),
            why: why.map(str::to_owned),
            number: None,
            context_file: None,
            findings_file: None,
            values: Vec::new(),
            size: None,
            reviewer: None,
        }
    }

    /// The filled brief a `brief` call printed, the scratch directory
    /// written `<scratch>`.
    fn filled(world: &World, printed: &[String]) -> String {
        let path = printed[0].strip_prefix("brief ").expect("brief line");
        let text = fs::read_to_string(path).expect("brief");
        without_digest(&text.replace(&world.scratch().display().to_string(), "<scratch>"))
    }

    // Acceptance 1: under protocol 2 `references/owner.md`, which a session
    // brief filled before #9212 removed that file still names, gives way to
    // `references/v2/owner.md`, filled whole.
    #[test]
    fn protocol_two_fills_the_v2_owner_brief_whole() {
        for kind in KINDS {
            let n = names(kind);
            let world = World::new(kind, n.epic);
            world.run.write("protocol", "2\n").expect("protocol");
            let issue = format!("{}#5", n.app);
            world.forge.add_project(n.app);
            world.forge.add_issue(&issue, "Do it", "Make X.");
            let mut step = Step::new("s1", StepKind::Issue, Some(&issue));
            step.note = "commits kept".to_owned();
            world
                .run
                .save_table(&StateTable::new(vec![step]))
                .expect("table");
            let printed = lines(steps::brief_at(
                &owner_args(&world.run, "s1", None),
                Some(ROOT),
            ));
            assert_eq!(printed[1], "description s1 own", "{printed:?}");
            assert_eq!(
                printed[4..],
                ["agent-type larch:epic-owner", "effort medium"],
                "{printed:?}"
            );
            let text = filled(&world, &printed);
            assert!(!text.contains("{{"), "{text}");
            assert!(!text.contains("${CLAUDE_PLUGIN_ROOT}"), "{text}");
            assert!(text.starts_with("# Step owner: s1 own\n"), "{text}");
            for value in [
                format!("issue {issue} of {} (<https://forge.test/{issue}>)", n.app),
                "session 1 started you".to_owned(),
                "**The step's note**: commits kept".to_owned(),
                "**Start**: New step: start at the default branch.".to_owned(),
                format!(
                    "**Land**: You land this step: `\"{ROOT}/scripts/larch.sh\" implement-epic land --handle <handle> --prs <PRs> --heads <heads>`, the step's PRs in order and each one's agreed head, 40 hex digits. The step keeps its commits."
                ),
                "start every call that builds, tests, lints, runs git or gh, or runs the repo's scripts with `cd <clone> &&`".to_owned(),
            ] {
                assert!(
                    super::super::expanded(&text).contains(&value),
                    "{kind:?} lacks {value}: {text}"
                );
            }
            assert_eq!(brief::lint_filled(&text), Vec::<String>::new());
            golden(kind, "owner.md", &text);
        }
    }

    /// #9971: a step that another command puts on the lists while an owner's
    /// brief is made stays there beside the owner's.
    #[test]
    fn a_brief_takes_its_slot_beside_another_commands_change() {
        for kind in KINDS {
            let n = names(kind);
            let world = World::new(kind, n.epic);
            world.run.write("protocol", "2\n").expect("protocol");
            let issue = format!("{}#5", n.app);
            world.forge.add_project(n.app);
            world.forge.add_issue(&issue, "Do it", "Make X.");
            let step = |name| Step::new(name, StepKind::Issue, Some(&issue));
            world
                .run
                .save_table(&StateTable::new(vec![step("s1"), step("s2")]))
                .expect("table");
            let (run, held) = (&world.run, std::sync::Barrier::new(2));
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    let lock = StateLock::take(run, "s2").expect("lock");
                    let mut lists = run.lists().expect("lists");
                    lists.running.push("s2".to_owned());
                    lists.finished.push("s2".to_owned());
                    held.wait();
                    std::thread::sleep(std::time::Duration::from_millis(300));
                    run.save_lists(&lists).expect("saved");
                    drop(lock);
                });
                held.wait();
                lines(steps::brief_at(&owner_args(run, "s1", None), Some(ROOT)));
            });
            let lists = world.run.lists().expect("lists");
            assert_eq!(lists.running, ["s2", "s1"]);
            assert_eq!(lists.finished, ["s2"]);
        }
    }

    /// #9971: two commands that log an anomaly at once, one of them the
    /// `record --reply` of an owner with no hand-back, keep both entries.
    #[test]
    fn anomalies_logged_at_once_are_all_kept() {
        let n = names(ForgeKind::GitHub);
        let world = World::new(ForgeKind::GitHub, n.epic);
        world.run.write("protocol", "2\n").expect("protocol");
        let (run, dir) = (&world.run, world.run.step_dir("s1").expect("dir"));
        let start = std::sync::Barrier::new(3);
        std::thread::scope(|scope| {
            for what in ["first", "second"] {
                let start = &start;
                scope.spawn(move || {
                    start.wait();
                    steps::log_anomaly(run, what, "here", "that", "-").expect("logged");
                });
            }
            start.wait();
            jobs_stopped(
                run,
                "s1",
                &dir,
                "s1 own",
                "returned with no hand-back",
                Vec::new(),
            )
            .expect("logged");
        });
        let kept = run.read("anomalies.md");
        for what in ["first", "second", "returned with no hand-back"] {
            assert_eq!(kept.matches(what).count(), 1, "{kept}");
        }
        for entry in ["A1", "A2", "A3"] {
            assert!(kept.contains(entry), "{kept}");
        }
    }

    /// The verbs `larch implement-epic --help` lists.
    fn known_verbs() -> Vec<String> {
        ImplementEpicCommand::augment_subcommands(clap::Command::new("implement-epic"))
            .get_subcommands()
            .map(|command| command.get_name().to_owned())
            .collect()
    }

    // Acceptance 2: every brief under `references/v2/` names only listed
    // verbs, and an owner's brief none that writes the state tables.
    #[test]
    fn every_v2_brief_names_only_verbs_the_help_lists() {
        let known = known_verbs();
        let known: Vec<&str> = known.iter().map(String::as_str).collect();
        assert!(known.contains(&"review-cli") && known.contains(&"await-file"));
        let mut briefs = 0;
        for entry in fs::read_dir(references().join("v2")).expect("v2") {
            let path = entry.expect("entry").path();
            let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else {
                continue;
            };
            // The parts of a debugged run (#9915) keep the bounds of the
            // brief they join.
            let role = brief::v2_role(match stem {
                "debugged" => "session",
                "bug-report" | "owner-cases" => "owner",
                "bug-report-cli" => "review",
                stem => stem,
            })
            .expect("a role");
            let text = fs::read_to_string(&path).expect("brief");
            assert_eq!(
                brief::check_verbs(role, &text, &known),
                Vec::<String>::new(),
                "{}",
                path.display()
            );
            let unknown = format!("{text}\nThen run `implement-epic no-such-verb`.\n");
            assert_eq!(
                brief::check_verbs(role, &unknown, &known).len(),
                1,
                "{stem}"
            );
            briefs += 1;
        }
        // #9211: the loop driver's text is `SKILL.md`, a session's.
        let skill = fs::read_to_string(references().join("../SKILL.md")).expect("SKILL.md");
        assert_eq!(
            brief::check_verbs(Role::Session, &skill, &known),
            Vec::<String>::new()
        );
        briefs += 1;
        assert!(briefs >= 8, "{briefs}");
        let owner = fs::read_to_string(references().join("v2/owner.md")).expect("owner");
        assert!(brief::verbs_named(&owner).len() > 20);
        for verb in ["set", "step"] {
            let naming = format!("{owner}\nThen `{verb} --run {{{{run}}}} {{{{step}}}}`.\n");
            assert_eq!(
                brief::check_verbs(Role::Owner, &naming, &known),
                vec![format!(
                    "an owner's brief names `{verb}`, which writes the state tables"
                )],
            );
        }
        // #9437: a bare `wait` span names no program.
        let bare = format!("{owner}\nThen `wait --run {{{{run}}}} --job j`.\n");
        assert_eq!(brief::check_verbs(Role::Owner, &bare, &known).len(), 1);
    }

    /// `larch implement-epic <verb>` with each value taken as a string, so a
    /// placeholder (`<step>`, `$RUN`) parses wherever a value does.
    fn verb_command(verb: &str) -> Option<clap::Command> {
        let root = ImplementEpicCommand::augment_subcommands(clap::Command::new("implement-epic"));
        let command = root.find_subcommand(verb)?.clone();
        Some(command.mut_args(|arg| {
            if arg.get_action().takes_values() {
                arg.value_parser(clap::builder::ValueParser::string())
            } else {
                arg
            }
        }))
    }

    /// Parse a code span's words as `larch implement-epic <verb>` does; a
    /// refusal for a required argument names it. A verb `--help` doesn't
    /// list is [`brief::check_verbs`]'s to refuse.
    /// A handle is a session's as `$HANDLE`, else its step's.
    fn parse(verb: &str, words: &[String]) -> Result<(), String> {
        let Some(command) = verb_command(verb) else {
            return Ok(());
        };
        let words = &handles::example(verb, words, !words.iter().any(|word| word == "$HANDLE"))?;
        let parses = |extra: &[&str]| {
            let argv = std::iter::once(verb)
                .chain(words.iter().map(String::as_str))
                .chain(extra.iter().copied());
            command.clone().try_get_matches_from(argv)
        };
        let Err(error) = parses(&[]) else {
            return Ok(());
        };
        if error.kind() != clap::error::ErrorKind::MissingRequiredArgument {
            return Err(format!("with words it refuses: {}", error.kind()));
        }
        let named = |long: &str| {
            words
                .iter()
                .any(|word| word.split('=').next() == Some(&format!("--{long}")))
        };
        let missing: Vec<String> = command
            .get_arguments()
            .filter(|arg| arg.is_required_set())
            .filter_map(|arg| arg.get_long())
            .filter(|long| !named(long))
            .map(|long| format!("`--{long}`"))
            .collect();
        if !missing.is_empty() {
            return Err(format!("without its required {}", missing.join(", ")));
        }
        // A flag required unless another is there (`brief --step`), or a
        // positional: the one whose addition makes the words parse.
        for arg in command.get_arguments() {
            if let Some(long) = arg.get_long().filter(|long| !named(long)) {
                let flag = format!("--{long}");
                let extra: &[&str] = if arg.get_action().takes_values() {
                    &[&flag, "x"]
                } else {
                    &[&flag]
                };
                if parses(extra).is_ok() {
                    return Err(format!("without its required `{flag}`"));
                }
            }
        }
        if parses(&["x"]).is_ok() {
            let given = words
                .iter()
                .enumerate()
                .filter(|(at, word)| {
                    let after_value_flag = at.checked_sub(1).is_some_and(|before| {
                        command.get_arguments().any(|arg| {
                            arg.get_action().takes_values()
                                && arg
                                    .get_long()
                                    .is_some_and(|long| words[before] == format!("--{long}"))
                        })
                    });
                    !word.starts_with("--") && !after_value_flag
                })
                .count();
            if let Some(arg) = command.get_positionals().nth(given) {
                return Err(format!(
                    "without its required `<{}>`",
                    arg.get_id().as_str().to_uppercase()
                ));
            }
        }
        Err(format!("with words it refuses: {}", error.kind()))
    }

    /// The span of `text` that starts with `start`.
    fn span_from<'a>(text: &'a str, start: &str) -> &'a str {
        text.split('`')
            .find(|span| span.starts_with(start))
            .unwrap_or_else(|| panic!("the brief runs {start}"))
    }

    // #9208, the step's rule-5 triage: each command the session agent's
    // brief runs names every argument it requires. A copy that leaves one
    // out fails: `land-record --step`, `post-merge --commit`, `step`'s
    // operation, `brief`'s `--step` (or `--work`), `bgjob wait --tmpdir`, and
    // `larch.sh` by its bare name.
    #[test]
    fn the_session_brief_names_each_commands_required_arguments() {
        let session = fs::read_to_string(references().join("v2/session.md")).expect("session");
        assert_eq!(
            brief::check_arguments(&session, parse),
            Vec::<String>::new()
        );
        // #9209: the loop driver's text, `SKILL.md` since #9211, runs each
        // command as written too, its optional flags included.
        let driver = fs::read_to_string(references().join("../SKILL.md")).expect("driver");
        assert_eq!(brief::check_arguments(&driver, parse), Vec::<String>::new());
        let short = driver.replacen(" --projects \"$PROJECTS\"", "", 1);
        assert_ne!(short, driver);
        let problems = brief::check_arguments(&short, parse);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(
            problems[0].ends_with("runs `loop-grant` without its required `--projects`"),
            "{problems:?}"
        );
        for (verb, flag) in [("land-record", "--step"), ("post-merge", "--commit")] {
            let span = span_from(&session, &format!("{verb} --handle"));
            let at = span.find(flag).expect("flag");
            let end = span[at + flag.len() + 1..]
                .find(' ')
                .map_or(span.len(), |end| at + flag.len() + 1 + end);
            let short = format!("{}{}", &span[..at], span[end..].trim_start());
            let copy = session.replacen(span, short.trim_end(), 1);
            assert_eq!(
                brief::check_arguments(&copy, parse),
                vec![format!(
                    "`{}` runs `{verb}` without its required `{flag}`",
                    short.trim_end()
                )],
            );
        }
        let cases = [
            (
                span_from(&session, "step --handle $HANDLE start <step>"),
                "step --handle $HANDLE <step>",
                "`step --handle $HANDLE <step>` runs `step` without its required `<STEP>`",
            ),
            (
                span_from(
                    &session,
                    "brief --handle $HANDLE --step <step> --role skill",
                ),
                "brief --handle $HANDLE --role owner --template f",
                "`brief --handle $HANDLE --role owner --template f` runs `brief` without its required `--step`",
            ),
        ];
        for (span, short, problem) in cases {
            let copy = session.replacen(span, short, 1);
            assert_eq!(
                brief::check_arguments(&copy, parse),
                vec![problem.to_owned()]
            );
        }
        let wait = span_from(
            &session,
            "\"${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh\" bgjob wait",
        );
        let short = wait.replacen(" --tmpdir <step dir>", "", 1);
        let copy = session.replacen(wait, &short, 1);
        assert_eq!(
            brief::check_arguments(&copy, parse),
            vec![format!(
                "`{short}` runs `bgjob wait` without its required `--tmpdir`"
            )]
        );
        let bare = wait.replacen("\"${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh\"", "larch.sh", 1);
        let copy = session.replacen(wait, &bare, 1);
        assert_eq!(
            brief::check_arguments(&copy, parse),
            vec![format!(
                "`{bare}` runs `larch.sh` by a name no agent's `PATH` holds: write `\"${{CLAUDE_PLUGIN_ROOT}}/scripts/larch.sh\"`"
            )]
        );
    }

    /// The frontmatter of the agent file `name`: its tools, and its other
    /// keys with their values.
    fn agent_file(name: &str) -> (Vec<String>, Vec<(String, String)>) {
        let path = references().join(format!("../../../agents/{name}.md"));
        let text = fs::read_to_string(path).expect("agent file");
        let front = text.split("---\n").nth(1).expect("frontmatter");
        let mut tools = Vec::new();
        let mut keys = Vec::new();
        for line in front.lines() {
            if let Some(tool) = line.strip_prefix("  - ") {
                tools.push(tool.to_owned());
            } else {
                let (key, value) = line.split_once(':').expect("key");
                keys.push((key.to_owned(), value.trim().to_owned()));
            }
        }
        (tools, keys)
    }

    // #9827: each launched type is a file of the plugin with the tools its
    // work takes, no model or effort of its own, and no Agent for a fixer.
    #[test]
    fn each_launched_type_is_an_agent_file_that_pins_no_model_or_effort() {
        let work = ["Read", "Edit", "Write", "Bash", "Grep", "Glob"];
        for (role, more) in [
            (Role::Owner, &["Agent", "TaskStop"][..]),
            (Role::Fixer, &["TaskStop"][..]),
        ] {
            let (agent, effort) = role.launch().expect("a type of its own");
            assert_eq!(effort, "medium");
            let name = agent.strip_prefix("larch:").expect("the plugin's own");
            let (tools, keys) = agent_file(name);
            assert_eq!(tools, [&work[..], more].concat(), "{name}");
            let named: Vec<&str> = keys.iter().map(|(key, _)| key.as_str()).collect();
            assert_eq!(named, ["name", "description", "tools"], "{name}");
            assert_eq!(keys[0].1, name);
        }
        for role in [
            Role::Session,
            Role::Reviewer,
            Role::Discuss,
            Role::Checker,
            Role::Skill,
        ] {
            assert_eq!(role.launch(), None, "{role:?}");
        }
    }

    /// The facts of a fixer's run that its report leaves out, among those the
    /// `changed:` and `checks:` lines of `brief`'s form ask for by `label`.
    fn left_out<'a>(brief: &str, report: &str, facts: &[(&str, &str, &'a str)]) -> Vec<&'a str> {
        let line = |text: &str, key: &str| {
            text.lines()
                .find_map(|line| line.strip_prefix(key))
                .unwrap_or_else(|| panic!("no {key} line"))
                .to_owned()
        };
        facts
            .iter()
            .filter(|(key, label, fact)| {
                assert!(line(brief, key).contains(label), "{key} asks no {label}");
                !line(report, key).contains(fact)
            })
            .map(|(_, _, fact)| *fact)
            .collect()
    }

    // Acceptance 8: the fixer's form asks for each failed attempt, workaround
    // and unchecked thing, and a report without one is short of that fact.
    #[test]
    fn a_fixer_report_that_leaves_out_an_attempt_or_a_workaround_is_short() {
        let form = fs::read_to_string(references().join("v2/fix.md")).expect("fix.md");
        assert!(form.contains("Keep each failed attempt, workaround and larch bug met"));
        let facts = [
            (
                "changed:",
                "each failed attempt",
                "a lock in the reader deadlocked",
            ),
            ("changed:", "each workaround", "ran the generator by hand"),
            ("checks:", "what you left unchecked", "GitLab not run"),
        ];
        let whole = "round: 1\nhead: a\nanswers: b fixed 1 disputed 0 later 0\nchanged: the writer takes the lock; a lock in the reader deadlocked; ran the generator by hand, as `make gen` fails\nchecks: make test passed; GitLab not run\n";
        assert_eq!(left_out(&form, whole, &facts), Vec::<&str>::new());
        for (_, _, fact) in facts {
            let short = whole.replace(fact, "");
            assert_eq!(left_out(&form, &short, &facts), [fact]);
        }
    }

    // #9827: an owner's brief names its rare cases' file by each part's title.
    #[test]
    fn the_owner_brief_names_each_part_of_its_rare_cases() {
        let owner = fs::read_to_string(references().join("v2/owner.md")).expect("owner");
        let cases = fs::read_to_string(references().join("v2/owner-cases.md")).expect("cases");
        let parts: Vec<&str> = cases
            .lines()
            .filter_map(|line| line.strip_prefix("## "))
            .collect();
        assert_eq!(parts.len(), 3, "{parts:?}");
        for part in parts {
            assert!(
                owner.contains(&format!(
                    "*{part}* of `${{CLAUDE_PLUGIN_ROOT}}/skills/implement-epic/references/v2/owner-cases.md`"
                )),
                "{part}"
            );
        }
        assert!(
            !cases.contains("{{") && !cases.contains("${"),
            "never filled"
        );
    }
}
