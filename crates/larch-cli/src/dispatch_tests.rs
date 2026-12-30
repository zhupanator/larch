//! What the generated Clap command dispatches, read in the test's process.
//!
//! `larch` prints its help from the same command, so none of these starts it.

#[cfg(test)]
mod tests {
    use std::{
        collections::{BTreeMap, BTreeSet},
        fs,
        path::{Path, PathBuf},
    };

    use clap::{CommandFactory as _, Parser as _, error::ErrorKind};

    use crate::{Cli, forge_guard};

    fn repo_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .expect("workspace root")
            .to_owned()
    }

    /// The parser with the commands of every family.
    fn whole_parser() -> clap::Command {
        let mut root = Cli::command();
        root.build();
        root
    }

    /// Commands the help of `root` lists under `domain`, or the domains without one.
    ///
    /// A raw-argument domain parses its verb itself and lists none; its verbs come
    /// from [`raw_argument_verbs`].
    fn dispatched_commands(root: &clap::Command, domain: Option<&str>) -> BTreeSet<String> {
        let command = domain.map_or(Some(root), |domain| root.find_subcommand(domain));
        command
            .into_iter()
            .flat_map(clap::Command::get_subcommands)
            // Clap adds its own `help` to all that it builds.
            .filter(|command| !command.is_hide_set() && command.get_name() != "help")
            .map(|command| command.get_name().to_owned())
            .collect()
    }

    /// Verbs a raw-argument domain dispatches, read from its own dispatch code.
    ///
    /// Clap lists none for these domains. A form this misses fails the comparison,
    /// because the verb's row then names a command that is not dispatched.
    fn raw_argument_verbs(domain: &str) -> BTreeSet<String> {
        let (path, sections): (_, &[_]) = match domain {
            "generate" => (
                "crates/larch-cli/src/rendering_commands.rs",
                &[
                    ("const REVIEWERS: &[Reviewer]", "\n];", "verb: \""),
                    ("pub fn generate(", "\n}", "verb == \""),
                    ("fn is_generator_verb(", "\n}", " \""),
                ],
            ),
            "stall-recovery" => (
                "crates/larch-cli/src/stall_recovery_commands.rs",
                &[("    match verb.as_str() {", "other =>", "\n        \"")],
            ),
            _ => return BTreeSet::new(),
        };
        let source = fs::read_to_string(repo_root().join(path)).expect("read dispatch source");
        sections
            .iter()
            .flat_map(|(start, end, before_verb)| {
                let (_, section) = source.split_once(start).expect("dispatch section start");
                let (section, _) = section.split_once(end).expect("dispatch section end");
                section.split(before_verb).skip(1)
            })
            .filter_map(|text| text.split_once('"'))
            .map(|(verb, _)| verb.to_owned())
            .collect()
    }

    fn registered_rust_commands() -> BTreeMap<String, BTreeSet<String>> {
        let registry: toml::Table =
            fs::read_to_string(repo_root().join("crates/larch-lint/data/command-registry.toml"))
                .expect("read command registry")
                .parse()
                .expect("parse command registry");
        let mut registered: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for row in registry["commands"].as_array().expect("command rows") {
            let field = |name: &str| row[name].as_str().expect("string field").to_owned();
            if field("owner") == "rust" {
                registered
                    .entry(field("domain"))
                    .or_default()
                    .insert(field("verb"));
            }
        }
        registered
    }

    /// Differences between the dispatched commands and `registered`, both ways.
    fn registry_drift(mut registered: BTreeMap<String, BTreeSet<String>>) -> Vec<String> {
        let root = whole_parser();
        // Hidden domains are absent from the top-level help but still have rows.
        let domains: BTreeSet<String> = dispatched_commands(&root, None)
            .into_iter()
            .chain(registered.keys().cloned())
            .collect();
        assert!(domains.len() > 1, "dispatcher help lists no domains");
        let mut drift = Vec::new();
        for domain in domains {
            let mut dispatched = dispatched_commands(&root, Some(&domain));
            dispatched.extend(raw_argument_verbs(&domain));
            let rows = registered.remove(&domain).unwrap_or_default();
            for verb in dispatched.difference(&rows) {
                drift.push(format!("{domain} {verb} has no Rust ownership row"));
            }
            for verb in rows.difference(&dispatched) {
                drift.push(format!("{domain} {verb} is registered but not dispatched"));
            }
        }
        drift
    }

    #[test]
    fn dispatcher_and_command_registry_name_the_same_commands() {
        let drift = registry_drift(registered_rust_commands());
        assert!(drift.is_empty(), "{}", drift.join("\n"));
    }

    #[test]
    fn a_live_command_without_a_finished_row_is_drift() {
        let selectors = [
            ("agent", "check-reviewers"),
            ("bgjob", "reap"),
            ("plugin", "read-version"),
            ("release", "package-asset"),
            ("session", "entry-gate"),
            ("upgrade-larch", "sparse-dirs"),
        ];
        let mut registered = registered_rust_commands();
        for (domain, verb) in selectors {
            assert!(
                registered
                    .get_mut(domain)
                    .is_some_and(|rows| rows.remove(verb))
            );
        }
        assert_eq!(
            registry_drift(registered),
            selectors.map(|(domain, verb)| format!("{domain} {verb} has no Rust ownership row"))
        );
    }

    #[test]
    fn a_raw_argument_command_without_a_row_is_drift() {
        for (domain, verb) in [("generate", "topology-docs"), ("stall-recovery", "lint")] {
            let mut registered = registered_rust_commands();
            assert!(
                registered
                    .get_mut(domain)
                    .is_some_and(|rows| rows.remove(verb))
            );
            assert_eq!(
                registry_drift(registered),
                [format!("{domain} {verb} has no Rust ownership row")]
            );
        }
    }

    #[test]
    fn release_publication_commands_have_help_of_their_own() {
        for command in ["finish", "promote", "promote-latest"] {
            let Err(help) = Cli::try_parse_from(["larch", "release", command, "--help"]) else {
                panic!("release {command} --help ran the command");
            };
            assert_eq!(help.kind(), ErrorKind::DisplayHelp, "release {command}");
            assert_eq!(help.exit_code(), 0, "release {command}");
            assert!(
                help.to_string()
                    .contains(&format!("Usage: larch release {command}")),
                "release {command} did not enter the Rust CLI"
            );
        }
    }

    /// One command a skill runs, for every command family that reads or mutates
    /// forge state.
    const FAMILIES: &[&[&str]] = &[
        &["admission", "gate"],
        &["analyze-bugs", "prefetch"],
        &["analyze-issues", "fetch"],
        &["audit-runs", "preflight"],
        &[
            "audit-epic",
            "snapshot",
            "--repository",
            "group/project",
            "--issue",
            "1",
            "--repo-root",
            "/nonexistent",
            "--output-root",
            "/nonexistent",
            "--output",
            "/nonexistent/snapshot.json",
            "--worktree",
            "/nonexistent/worktree",
        ],
        &["blocker", "all-open"],
        &["clarify", "state"],
        &["debate", "init"],
        &["decompose", "prepare"],
        &["design", "step0-parse"],
        &["diagrams", "upsert"],
        &["difficulty", "sync-labels"],
        &["epic", "prepare"],
        &["execution-issues", "flush"],
        &["final-report", "write"],
        &["forked-repo", "setup"],
        &["gh", "resolve-repo"],
        &["implement", "preflight"],
        &["implement-finalize", "teardown"],
        &["issue", "state"],
        &["learn-from-bugs", "prepare"],
        &["merge", "pr"],
        &["oos", "file"],
        &["plan", "validate"],
        &["plan-receipt", "refresh"],
        &["pr", "create"],
        &["push", "branch"],
        &["rejected-analysis", "prepare"],
        &["report-tokens", "analyze"],
        &["ship", "pr"],
        &["stall-recovery", "classify"],
        &["tracking", "post-issue"],
        &["tracking-issue", "read"],
        &["triage", "inspect"],
        &["voter-calibration", "snapshot"],
    ];

    /// `main` asks the guard before it runs any command. `tests/forge_guard.rs`
    /// shows with the real program that a guarded command then refuses before any
    /// call of `gh`.
    #[test]
    fn every_family_that_needs_github_is_guarded() {
        for arguments in FAMILIES {
            let cli = Cli::try_parse_from(std::iter::once(&"larch").chain(*arguments))
                .unwrap_or_else(|error| panic!("{arguments:?}: {error}"));
            assert!(forge_guard::forge_scoped(&cli.domain), "{arguments:?}");
        }
    }

    /// Building the parser of every family is most of what a start of larch costs.
    #[test]
    fn a_family_is_built_only_when_it_is_called() {
        let mut root = Cli::command();
        let built = |root: &clap::Command| {
            root.get_subcommands()
                .filter(|family| family.has_subcommands())
                .map(|family| family.get_name().to_owned())
                .collect::<Vec<_>>()
        };
        // These two take arguments beside their commands, which `Later` can't hold.
        assert_eq!(
            built(&root),
            ["status", "lint"],
            "wrap a new family in `Later`"
        );
        root.try_get_matches_from_mut(["larch", "example", "echo", "hello"])
            .expect("a command");
        assert_eq!(built(&root), ["example", "status", "lint"]);
    }

    /// `tests/epic_commands.rs` runs one command of each pair and compares them.
    #[test]
    fn the_legacy_umbrella_domains_are_hidden_aliases() {
        let root = Cli::command();
        for (legacy, current) in [("umbrella", "epic"), ("audit-umbrella", "audit-epic")] {
            let command = root.find_subcommand(legacy).expect("legacy domain");
            assert_eq!(command.get_name(), current);
            assert_eq!(command.get_visible_aliases().count(), 0, "{current}");
        }
        let listed = dispatched_commands(&whole_parser(), None);
        assert!(listed.contains("epic") && listed.contains("audit-epic"));
        assert!(!listed.contains("umbrella") && !listed.contains("audit-umbrella"));
    }
}
