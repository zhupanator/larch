#![cfg(unix)]

use assert_cmd::Command;
use larch_test_support::write_program;
use predicates::prelude::*;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Stdio,
};
use tempfile::TempDir;

#[path = "support/vendor_end.rs"]
mod vendor_end;

const SOURCE: &str =
    "https://raw.githubusercontent.com/zhupanator/larch/main/.claude-plugin/marketplace.json";

struct Harness {
    _temp: TempDir,
    home: PathBuf,
    data: PathBuf,
    fake_bin: PathBuf,
    old_root: PathBuf,
    new_root: PathBuf,
    state: PathBuf,
    /// The fake harness registry: `claude plugin install|update` rewrites it
    /// and `claude plugin list --json` reads the installed version from it,
    /// so a rollback is observable only through the file the driver restores.
    registry: PathBuf,
    log: PathBuf,
}

impl Harness {
    fn new() -> Self {
        let temp = tempfile::tempdir().expect("tempdir");
        let home = temp.path().join("home");
        let data = temp.path().join("data");
        let fake_bin = temp.path().join("fake-bin");
        let state = temp.path().join("state");
        let log = temp.path().join("calls.log");
        let registry = home.join(".claude/plugins/installed_plugins.json");
        fs::create_dir_all(&fake_bin).expect("fake bin");
        fs::create_dir_all(&data).expect("plugin data");
        fs::create_dir_all(&state).expect("state");
        fs::write(state.join("desired"), "2.0.0").expect("desired state");
        fs::write(state.join("marketplace"), "remote").expect("marketplace state");
        let cache = home.join(".claude/plugins/cache/larch-local/larch");
        let old_root = cache.join("1.0.0");
        let new_root = cache.join("2.0.0");
        install_root(&old_root, "1.0.0", &state, &registry, &log);
        install_root(&new_root, "2.0.0", &state, &registry, &log);
        write_program(
            &fake_bin.join("claude"),
            &claude_script(&state, &registry, &log, &old_root, &new_root),
        );
        let harness = Self {
            _temp: temp,
            home,
            data,
            fake_bin,
            old_root,
            new_root,
            state,
            registry,
            log,
        };
        harness.set_installed("1.0.0");
        harness
    }

    fn set_installed(&self, version: &str) {
        let root = if version == "2.0.0" {
            &self.new_root
        } else {
            &self.old_root
        };
        fs::write(&self.registry, registry_document(version, root)).expect("registry write");
    }

    fn installed_version(&self) -> String {
        let document: serde_json::Value =
            serde_json::from_slice(&fs::read(&self.registry).expect("registry read"))
                .expect("registry JSON");
        document["plugins"]["larch@larch-local"][0]["version"]
            .as_str()
            .expect("registry version")
            .to_owned()
    }

    fn command(&self) -> Command {
        Command::from_std(self.std_command())
    }

    fn std_command(&self) -> std::process::Command {
        let coverage_profile = std::env::var_os("LLVM_PROFILE_FILE");
        let mut command = std::process::Command::new(assert_cmd::cargo::cargo_bin("larch"));
        command
            .env_clear()
            .env("HOME", &self.home)
            .env("PATH", format!("{}:/bin", self.fake_bin.display()))
            .env("CLAUDE_PLUGIN_DATA", &self.data)
            .env("CLAUDE_PLUGIN_ROOT", &self.old_root)
            .env("LARCH_EXPECTED_STABLE_VERSION", "2.0.0");
        if let Some(profile) = coverage_profile {
            command.env("LLVM_PROFILE_FILE", profile);
        }
        command
    }

    fn set(&self, name: &str, value: &str) {
        fs::write(self.state.join(name), value).expect("state write");
    }

    fn flag(&self, name: &str) {
        fs::write(self.state.join(name), "1").expect("flag");
    }

    /// Record an install beside the user-scope one, in the registry of `config`
    /// or in the shared one.
    fn other(&self, config: Option<&Path>, name: &str, scope: &str, directory: &str) {
        let rows = config.unwrap_or(&self.state).join("others");
        fs::create_dir_all(&rows).expect("rows");
        fs::write(rows.join(name), format!("{scope}\n{directory}\n1.0.0\n")).expect("row");
    }

    fn other_version(&self, config: Option<&Path>, name: &str) -> String {
        let row = config.unwrap_or(&self.state).join("others").join(name);
        let row = fs::read_to_string(row).expect("row");
        row.lines().nth(2).expect("version").to_owned()
    }

    /// A project's directory, as Claude Code records it.
    fn project(&self, name: &str) -> PathBuf {
        let path = self.home.join(name);
        fs::create_dir_all(path.join(".claude")).expect("project");
        fs::canonicalize(path).expect("physical")
    }

    fn clear(&self, name: &str) {
        let _ = fs::remove_file(self.state.join(name));
    }
}

#[test]
fn auxiliary_commands_preserve_their_machine_output() {
    let harness = Harness::new();
    harness
        .command()
        .arg("upgrade-larch")
        .arg("sparse-dirs")
        .assert()
        .success()
        .stdout(".claude-plugin\n");
    harness
        .command()
        .arg("upgrade-larch")
        .arg("release-step7-root")
        .assert()
        .success()
        .stdout(format!("RESOLVED_ROOT={}\n", harness.old_root.display()));

    harness
        .command()
        .args([
            "upgrade-larch",
            "release-step7-root",
            "1.2.3",
            "--current-version",
            "1.2.3",
        ])
        .assert()
        .failure()
        .stderr(predicates::str::contains(
            "cannot be used with '--current-version <CURRENT_VERSION>'",
        ));
}

#[test]
fn no_op_repairs_and_verifies_the_binary_without_python() {
    let harness = Harness::new();
    harness.set_installed("2.0.0");
    for part in ["bin/larch", "bin/larch.text"] {
        fs::remove_file(harness.new_root.join(part)).expect("remove broken binary");
    }
    harness
        .command()
        .env("CLAUDE_PLUGIN_ROOT", &harness.new_root)
        .arg("upgrade-larch")
        .arg("run")
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "Binary verification passed. No upgrade needed.",
        ));
    assert!(harness.new_root.join("bin/larch").is_file());
    assert!(
        !fs::read_to_string(&harness.log)
            .expect("log")
            .contains("python")
    );
}

#[test]
fn ordinary_upgrade_preflights_then_preserves_the_active_old_root() {
    let harness = Harness::new();
    let marker = harness.old_root.join("active-session");
    fs::write(&marker, "old").expect("marker");
    harness
        .command()
        .env("GH_TOKEN", "must-not-be-forwarded")
        .env("GITHUB_TOKEN", "must-not-be-forwarded")
        .env("GH_CONFIG_DIR", harness.home.join(".config/gh"))
        .arg("upgrade-larch")
        .arg("run")
        .assert()
        .success()
        .stderr(
            predicate::str::contains("LARCH_RESTART_REQUIRED=true")
                .and(predicate::str::contains("LARCH_NEW_VERSION_INSTALLED=true")),
        );
    assert_eq!(fs::read_to_string(marker).expect("old marker"), "old");
    let log = fs::read_to_string(&harness.log).expect("log");
    let preflight = log
        .find("bootstrap --preflight-release 2.0.0")
        .expect("preflight");
    let refresh = log
        .find("claude plugin marketplace update larch-local")
        .expect("refresh");
    assert!(preflight < refresh);
    assert!(!log.contains("bootstrap-gh-token-present"));
    assert!(log.contains("bootstrap-gh-config-present"));
}

/// The installation is one for every account: plugin commands act on it from
/// any session's configuration directory, and under accounts that select none.
#[test]
fn an_upgrade_acts_on_the_shared_installation_whatever_the_account() {
    for accounts in [false, true] {
        let harness = Harness::new();
        let private = harness.home.join("private");
        fs::create_dir_all(&private).expect("private");
        fs::write(private.join("settings.json"), r#"{"apiKeyHelper":"x"}"#).expect("settings");
        if accounts {
            let directory = harness.home.join(".config/larch");
            fs::create_dir_all(&directory).expect("directory");
            let entry = "[accounts.other]\nclaude = \"~/other\"\n";
            fs::write(directory.join("larch.toml"), entry).expect("accounts");
        }
        harness
            .command()
            .env("CLAUDECODE", "1")
            .env("CLAUDE_CONFIG_DIR", &private)
            .arg("upgrade-larch")
            .arg("run")
            .assert()
            .success()
            .stderr(predicate::str::contains("LARCH_NEW_VERSION_INSTALLED=true"));
        assert_eq!(harness.installed_version(), "2.0.0");
        let log = fs::read_to_string(&harness.log).expect("log");
        assert!(log.contains("claude plugin"), "{log}");
        assert!(!log.contains("claude under"), "{log}");
    }
}

#[test]
fn upgrade_queries_the_driver_for_latest_stable_when_no_expected_version_is_set() {
    let harness = Harness::new();
    harness
        .command()
        .env_remove("LARCH_EXPECTED_STABLE_VERSION")
        .arg("upgrade-larch")
        .arg("run")
        .assert()
        .success()
        .stderr(predicate::str::contains("LARCH_NEW_VERSION_INSTALLED=true"));
    let log = fs::read_to_string(&harness.log).expect("log");
    assert!(log.contains("bootstrap --latest-stable-version"));
    assert!(log.contains("bootstrap --preflight-release 2.0.0"));
}

#[test]
fn release_step7_can_keep_execution_and_installed_roots_separate() {
    let harness = Harness::new();
    harness
        .command()
        .env("CLAUDE_PLUGIN_ROOT", &harness.new_root)
        .args(["upgrade-larch", "run", "--plugin-root"])
        .arg(&harness.old_root)
        .assert()
        .success()
        .stderr(predicate::str::contains("LARCH_NEW_VERSION_INSTALLED=true"));
}

#[test]
fn preflight_uses_the_driver_root_when_the_install_target_predates_the_flag() {
    let harness = Harness::new();
    // Simulate upgrading from a version whose larch.sh predates
    // `--preflight-release` (e.g. 53.x), which errors on the flag. The preflight
    // must still succeed by running the driver's (CLAUDE_PLUGIN_ROOT) larch.sh,
    // not the install target's.
    write_program(
        &harness.old_root.join("scripts/larch.sh"),
        "#!/bin/sh\ncase \"$1\" in\n--preflight-release) echo 'unexpected argument' >&2; exit 1 ;;\nesac\n",
    );
    harness
        .command()
        .env("CLAUDE_PLUGIN_ROOT", &harness.new_root)
        .env("LARCH_EXPECTED_STABLE_VERSION", "2.0.0")
        .args(["upgrade-larch", "run", "--plugin-root"])
        .arg(&harness.old_root)
        .assert()
        .success()
        .stderr(predicate::str::contains("LARCH_NEW_VERSION_INSTALLED=true"));
}

#[test]
fn active_old_session_is_refreshed_without_deleting_its_cache_root() {
    let harness = Harness::new();
    harness.set_installed("2.0.0");
    harness
        .command()
        .arg("upgrade-larch")
        .arg("run")
        .assert()
        .success()
        .stderr(
            predicate::str::contains("still running cached larch 1.0.0")
                .and(predicate::str::contains("LARCH_RESTART_REQUIRED=true")),
        );
    assert!(harness.old_root.join("bin/larch").is_file());
    assert!(harness.new_root.join("bin/larch").is_file());
}

#[test]
fn marketplace_migration_removes_only_the_legacy_clone_and_reinstalls() {
    let harness = Harness::new();
    harness.set("marketplace", "legacy");
    let clone = harness
        .home
        .join(".claude/plugins/marketplaces/larch-local");
    fs::create_dir_all(&clone).expect("clone");
    fs::write(clone.join("legacy"), "legacy").expect("legacy marker");
    harness
        .command()
        .arg("upgrade-larch")
        .arg("run")
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "LARCH_MARKETPLACE_RECONCILED=true",
        ));
    assert!(!clone.exists());
    assert!(harness.old_root.is_dir());
    let log = fs::read_to_string(&harness.log).expect("log");
    assert!(log.contains(&format!("claude plugin marketplace add {SOURCE}")));
    assert!(log.contains("claude plugin install larch@larch-local"));
}

#[test]
fn marketplace_migration_refuses_a_symlinked_clone_before_mutating() {
    let harness = Harness::new();
    harness.set("marketplace", "legacy");
    let clone = harness
        .home
        .join(".claude/plugins/marketplaces/larch-local");
    fs::create_dir_all(clone.parent().expect("clone parent")).expect("clone parent");
    let target = harness.home.join("outside-marketplace");
    fs::create_dir_all(&target).expect("symlink target");
    std::os::unix::fs::symlink(&target, &clone).expect("clone symlink");

    harness
        .command()
        .arg("upgrade-larch")
        .arg("run")
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "Marketplace migration refused a symlinked marketplace clone",
        ));
    let log = fs::read_to_string(&harness.log).expect("log");
    assert!(!log.contains("claude plugin marketplace remove larch-local"));
    assert_eq!(harness.installed_version(), "1.0.0");
}

#[test]
fn upgrade_rejects_relative_home_and_plugin_data_paths_before_children_run() {
    let harness = Harness::new();
    harness
        .command()
        .env("HOME", "relative-home")
        .arg("upgrade-larch")
        .arg("run")
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "HOME must be an absolute safe path",
        ));
    harness
        .command()
        .env("CLAUDE_PLUGIN_DATA", "relative-data")
        .arg("upgrade-larch")
        .arg("run")
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "CLAUDE_PLUGIN_DATA must be an absolute safe path",
        ));
    assert!(!harness.log.exists(), "no child command should run");
}

#[test]
fn ambiguous_installed_roots_fail_closed_with_retry_guidance() {
    let harness = Harness::new();
    harness.set_installed("2.0.0");
    harness.flag("ambiguous");
    harness
        .command()
        .env("CLAUDE_PLUGIN_ROOT", &harness.new_root)
        .arg("upgrade-larch")
        .arg("run")
        .assert()
        .failure()
        .stderr(predicate::str::contains("Recovery: retry /upgrade-larch"));
}

#[test]
fn interrupted_preflight_is_retryable_and_does_not_mutate_plugin_state() {
    let harness = Harness::new();
    harness.flag("fail_preflight");
    harness
        .command()
        .arg("upgrade-larch")
        .arg("run")
        .assert()
        .failure()
        .stderr(predicate::str::contains("stable release preflight failed"));
    assert_eq!(harness.installed_version(), "1.0.0");
    harness.clear("fail_preflight");
    harness
        .command()
        .arg("upgrade-larch")
        .arg("run")
        .assert()
        .success();
}

#[test]
fn unproven_release_pin_stops_the_upgrade_before_the_marketplace_is_touched() {
    let harness = Harness::new();
    harness.flag("skip_pin_proof");
    harness
        .command()
        .arg("upgrade-larch")
        .arg("run")
        .assert()
        .failure()
        .stderr(predicate::str::contains("come from one commit"));
    let log = fs::read_to_string(&harness.log).expect("log");
    assert!(log.contains("bootstrap --preflight-release 2.0.0"));
    assert!(!log.contains("plugin marketplace update"));
    assert!(!log.contains("plugin install"));
    assert!(!log.contains("plugin update"));
    assert_eq!(harness.installed_version(), "1.0.0");
}

#[test]
fn missing_plugin_data_fails_closed_before_any_mutation_with_the_remedy() {
    let harness = Harness::new();
    harness
        .command()
        .env_remove("CLAUDE_PLUGIN_DATA")
        .arg("upgrade-larch")
        .arg("run")
        .assert()
        .failure()
        .stderr(
            predicate::str::contains("CLAUDE_PLUGIN_DATA is required")
                .and(predicate::str::contains("docs/installation-and-setup.md")),
        );
    let log = fs::read_to_string(&harness.log).expect("log");
    assert!(!log.contains("bootstrap --preflight-release"));
    assert_eq!(harness.installed_version(), "1.0.0");
    assert_eq!(
        fs::read_to_string(harness.state.join("marketplace")).expect("marketplace state"),
        "remote"
    );
}

#[test]
fn failed_refresh_and_failed_install_leave_the_prior_root_usable() {
    let harness = Harness::new();
    harness.flag("fail_refresh");
    harness
        .command()
        .arg("upgrade-larch")
        .arg("run")
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "prior plugin cache root was not changed",
        ));
    assert!(harness.old_root.join("bin/larch").is_file());
    harness.clear("fail_refresh");
    harness.flag("fail_install");
    harness
        .command()
        .arg("upgrade-larch")
        .arg("run")
        .assert()
        .code(7)
        .stderr(predicate::str::contains("Plugin install failed"));
    assert!(harness.old_root.join("bin/larch").is_file());
}

/// Replays #9099: a clone that enables larch through `.claude/settings.json`
/// holds a project-scope registry entry pinned to an older version. The
/// driver must read user scope only, so that entry neither aborts the upgrade
/// nor the no-op repair, and the release Step 7 root still resolves.
#[test]
fn project_scope_pin_in_another_clone_does_not_block_the_upgrade() {
    let harness = Harness::new();
    harness.flag("project_scope_pin");
    harness
        .command()
        .arg("upgrade-larch")
        .arg("run")
        .assert()
        .success()
        .stderr(
            predicate::str::contains("Upgrading larch from 1.0.0 to 2.0.0")
                .and(predicate::str::contains("LARCH_NEW_VERSION_INSTALLED=true"))
                .and(predicate::str::contains(
                    "Installed larch plugin version (user scope): 2.0.0",
                ))
                .and(predicate::str::contains("user-scope larch version").not()),
        );
    assert_eq!(harness.installed_version(), "2.0.0");
    let log = fs::read_to_string(&harness.log).expect("log");
    assert!(log.contains("bootstrap bootstrap self-check"));

    harness
        .command()
        .env("CLAUDE_PLUGIN_ROOT", &harness.new_root)
        .arg("upgrade-larch")
        .arg("run")
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "Binary verification passed. No upgrade needed.",
        ));
    harness
        .command()
        .env("CLAUDE_PLUGIN_ROOT", harness.home.join("not-a-cache-root"))
        .arg("upgrade-larch")
        .arg("release-step7-root")
        .assert()
        .success()
        .stdout(format!("RESOLVED_ROOT={}\n", harness.new_root.display()));

    // A project pin at the same version but a foreign install path is the
    // sibling shape: one version, two paths. The no-op repair must still
    // resolve the user-scope root alone.
    harness.clear("project_scope_pin");
    harness.flag("project_scope_pin_latest");
    harness
        .command()
        .env("CLAUDE_PLUGIN_ROOT", &harness.new_root)
        .arg("upgrade-larch")
        .arg("run")
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "Binary verification passed. No upgrade needed.",
        ));
}

/// A registry that predates per-project enablement has no `scope` field on
/// any row; those rows are the user-scope record. Once any row carries
/// `scope`, an unscoped row is no longer trusted as user scope.
#[test]
fn scopeless_rows_count_as_user_scope_only_when_no_row_is_scoped() {
    let legacy = Harness::new();
    legacy.flag("unscoped_rows");
    legacy
        .command()
        .arg("upgrade-larch")
        .arg("run")
        .assert()
        .success()
        .stderr(
            predicate::str::contains("Upgrading larch from 1.0.0 to 2.0.0")
                .and(predicate::str::contains("LARCH_NEW_VERSION_INSTALLED=true")),
        );
    assert_eq!(legacy.installed_version(), "2.0.0");

    let mixed = Harness::new();
    mixed.flag("project_scope_pin_unscoped");
    mixed
        .command()
        .arg("upgrade-larch")
        .arg("run")
        .assert()
        .success()
        .stderr(
            predicate::str::contains("Upgrading larch from 1.0.0 to 2.0.0")
                .and(predicate::str::contains("LARCH_NEW_VERSION_INSTALLED=true"))
                .and(predicate::str::contains("user-scope larch versions").not()),
        );
    assert_eq!(mixed.installed_version(), "2.0.0");
}

/// A failed registry read is not an absent install. Falling back to the root
/// name would bypass the conflict check and could upgrade over an unknown
/// user-scope state, so the driver refuses before any mutation.
#[test]
fn unreadable_registry_stops_before_any_plugin_mutation() {
    let harness = Harness::new();
    harness.flag("fail_list");
    harness
        .command()
        .arg("upgrade-larch")
        .arg("run")
        .assert()
        .failure()
        .stderr(
            predicate::str::contains(
                "Cannot read the installed larch version: claude plugin list --json exited 1",
            )
            .and(predicate::str::contains(
                "Upgrade stopped before changing plugin state",
            )),
        );
    assert_eq!(harness.installed_version(), "1.0.0");
    let log = fs::read_to_string(&harness.log).expect("log");
    assert!(!log.contains("bootstrap --preflight-release"));
    assert!(!log.contains("plugin marketplace update"));
    assert!(!log.contains("plugin update"));
}

#[test]
fn conflicting_user_scope_entries_stop_before_any_plugin_mutation() {
    let harness = Harness::new();
    harness.flag("user_scope_conflict");
    harness
        .command()
        .arg("upgrade-larch")
        .arg("run")
        .assert()
        .failure()
        .stderr(
            predicate::str::contains(
                "reported 2 user-scope larch versions (1.0.0, 9.9.9); the driver needs exactly one",
            )
            .and(predicate::str::contains(
                "Upgrade stopped before changing plugin state",
            )),
        );
    assert_eq!(harness.installed_version(), "1.0.0");
    let log = fs::read_to_string(&harness.log).expect("log");
    assert!(!log.contains("plugin marketplace update"));
    assert!(!log.contains("plugin update"));
    assert!(!log.contains("plugin install"));
}

/// Replays #9097: `claude plugin update` moved the active root to a version
/// whose `bin/larch` never materialized, which bricked every new session.
#[test]
fn failed_new_root_bootstrap_rolls_the_active_root_back_then_retries_cleanly() {
    let harness = Harness::new();
    harness.flag("fail_bootstrap_2.0.0");
    // The v57.0.20 environment: a project-scope pin at the prior version must
    // not turn the post-restore user-scope check into RestoreUnverified.
    harness.flag("project_scope_pin");
    let marker = harness.old_root.join("rollback-marker");
    fs::write(&marker, "old").expect("marker");
    let mode_before = fs::metadata(&harness.registry)
        .expect("registry metadata")
        .permissions()
        .mode();
    harness
        .command()
        .arg("upgrade-larch")
        .arg("run")
        .assert()
        .failure()
        .stderr(
            predicate::str::contains("Upgrade incomplete")
                .and(predicate::str::contains(
                    "Rolled the active larch plugin root back to 1.0.0",
                ))
                .and(predicate::str::contains("Recovery: retry /upgrade-larch"))
                .and(predicate::str::contains("remain usable").not()),
        );
    assert_eq!(harness.installed_version(), "1.0.0");
    assert_eq!(
        fs::metadata(&harness.registry)
            .expect("restored registry metadata")
            .permissions()
            .mode(),
        mode_before
    );
    assert_eq!(fs::read_to_string(marker).expect("marker"), "old");
    assert!(harness.old_root.join("bin/larch").is_file());
    assert!(harness.new_root.is_dir());
    let log = fs::read_to_string(&harness.log).expect("log");
    let update = log.find("claude plugin update").expect("update");
    let reverify = log.rfind("claude plugin list --json").expect("owning-surface read");
    assert!(reverify > update, "rollback re-reads claude plugin list");

    harness.clear("fail_bootstrap_2.0.0");
    harness
        .command()
        .arg("upgrade-larch")
        .arg("run")
        .assert()
        .success()
        .stderr(predicate::str::contains("LARCH_NEW_VERSION_INSTALLED=true"));
    assert_eq!(harness.installed_version(), "2.0.0");
}

#[test]
fn post_flip_failure_without_a_registry_snapshot_names_the_stranded_root_and_repair() {
    let harness = Harness::new();
    harness.flag("fail_bootstrap_2.0.0");
    fs::remove_file(&harness.registry).expect("remove registry");
    // The driver reports the resolved root, so canonicalize past macOS /var.
    let root = fs::canonicalize(&harness.new_root)
        .expect("canonical new root")
        .display()
        .to_string();
    harness
        .command()
        .arg("upgrade-larch")
        .arg("run")
        .assert()
        .failure()
        .stderr(
            predicate::str::contains("No pre-install registry snapshot exists")
                .and(predicate::str::contains(format!(
                    "resolve CLAUDE_PLUGIN_ROOT to {root}."
                )))
                .and(predicate::str::contains("deny Edit, Write, and Bash"))
                .and(predicate::str::contains(format!(
                    "CLAUDE_PLUGIN_ROOT={root} CLAUDE_PLUGIN_DATA=<absolute-dir> {root}/scripts/larch.sh --version"
                )))
                .and(predicate::str::contains("remain usable").not()),
        );
    assert_eq!(harness.installed_version(), "2.0.0");
}

#[test]
fn rollback_refuses_to_clobber_a_registry_another_process_rewrote() {
    let harness = Harness::new();
    harness.flag("fail_bootstrap_2.0.0");
    harness.flag("registry_drift_2.0.0");
    harness
        .command()
        .arg("upgrade-larch")
        .arg("run")
        .assert()
        .failure()
        .stderr(
            predicate::str::contains("Rolling back the active plugin root failed")
                .and(predicate::str::contains(
                    "changed after the plugin install; another process owns the newer content",
                ))
                .and(predicate::str::contains("scripts/larch.sh --version")),
        );
    assert_eq!(harness.installed_version(), "2.0.0");
    assert!(
        fs::read(&harness.registry)
            .expect("registry")
            .ends_with(b"}\n"),
        "the foreign write survives"
    );
}

/// Another plugin's entry that arrived while the install ran is in the
/// registry the install left, and not in the snapshot taken before it.
#[test]
fn a_failed_upgrade_keeps_another_plugins_change() {
    let harness = Harness::new();
    harness.flag("fail_bootstrap_2.0.0");
    harness.flag("foreign_entry");
    harness
        .command()
        .arg("upgrade-larch")
        .arg("run")
        .assert()
        .failure()
        .stderr(
            predicate::str::contains("changed in more than larch's user-scope entry")
                .and(predicate::str::contains("scripts/larch.sh --version")),
        );
    let registry = fs::read_to_string(&harness.registry).expect("registry");
    assert!(registry.contains("other@market"), "{registry}");
}

/// A project's row of larch that arrived while the install ran isn't the
/// upgrade's to take back.
#[test]
fn a_failed_upgrade_keeps_a_projects_own_larch_row() {
    let harness = Harness::new();
    harness.flag("fail_bootstrap_2.0.0");
    harness.flag("project_row");
    harness
        .command()
        .args(["upgrade-larch", "run"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "changed in more than larch's user-scope entry",
        ));
    let registry = fs::read_to_string(&harness.registry).expect("registry");
    assert!(registry.contains("/a-project"), "{registry}");
}

#[test]
fn a_registry_that_cannot_be_read_after_the_install_is_not_rolled_back() {
    let harness = Harness::new();
    harness.flag("fail_bootstrap_2.0.0");
    harness.flag("registry_linked");
    harness
        .command()
        .args(["upgrade-larch", "run"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("can't be read after the plugin install"));
    assert_eq!(harness.installed_version(), "2.0.0");
}

#[test]
fn two_upgrades_at_once_install_once() {
    let harness = Harness::new();
    harness.flag("slow_install");
    // The one that installs nothing looks at the other installs too.
    harness.other(None, "managed", "managed", "-");
    std::thread::scope(|scope| {
        for account in ["one", "two"] {
            let mut command = harness.command();
            command.env("CLAUDE_CONFIG_DIR", harness.home.join(account));
            scope.spawn(move || {
                command
                    .args(["upgrade-larch", "run"])
                    .assert()
                    .success()
                    .stderr(
                        predicate::str::contains("LARCH_RESTART_REQUIRED=true")
                            .and(predicate::str::contains("Warning: larch stays at 1.0.0 for managed scope")),
                    )
            });
        }
    });
    assert_eq!(harness.installed_version(), "2.0.0");
    let log = fs::read_to_string(&harness.log).expect("log");
    assert!(!log.contains("overlap"), "{log}");
    assert_eq!(log.matches("claude plugin update").count(), 1, "{log}");
}

#[test]
fn same_version_reinstall_failure_does_not_restore_the_registry() {
    let harness = Harness::new();
    harness.set_installed("2.0.0");
    harness.flag("fail_bootstrap_2.0.0");
    harness
        .command()
        .arg("upgrade-larch")
        .arg("run")
        .assert()
        .failure()
        .stderr(
            predicate::str::contains("still running cached larch 1.0.0")
                .and(predicate::str::contains(
                    "left the plugin registry unchanged",
                ))
                .and(predicate::str::contains(format!(
                    "{}/scripts/larch.sh --version",
                    harness.new_root.display()
                ))),
        );
    assert_eq!(harness.installed_version(), "2.0.0");
}

/// A non-zero `claude plugin update` exit can still follow the registry
/// rewrite, which strands new sessions exactly like a failed bootstrap.
#[test]
fn install_that_fails_after_rewriting_the_registry_rolls_back() {
    let harness = Harness::new();
    harness.flag("fail_install_after_write");
    harness
        .command()
        .arg("upgrade-larch")
        .arg("run")
        .assert()
        .code(7)
        .stderr(
            predicate::str::contains("Plugin install failed after it rewrote the plugin registry")
                .and(predicate::str::contains(
                    "Rolled the active larch plugin root back to 1.0.0",
                ))
                .and(predicate::str::contains("was not modified").not()),
        );
    assert_eq!(harness.installed_version(), "1.0.0");
    assert!(harness.old_root.join("bin/larch").is_file());
}

/// A shutdown signal ends the child of an upgrade that already moved the
/// active root. Neither may stay: the child could write the registry later, and
/// new sessions would resolve a root whose executable never verified.
#[test]
fn a_terminated_upgrade_ends_its_child_and_restores_the_registry() {
    for hold in ["hold_install_after_write", "hold_bootstrap_2.0.0"] {
        let harness = Harness::new();
        harness.flag(hold);
        let before = fs::read(&harness.registry).expect("registry");
        let mut upgrade = harness
            .std_command()
            .args(["upgrade-larch", "run"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("upgrade");
        let written = harness.state.join("held.pid");
        vendor_end::assert_term_ends_vendor(&mut upgrade, &written);
        assert_eq!(
            fs::read(&harness.registry).expect("registry"),
            before,
            "{hold}"
        );
    }
}

/// What an upgrade said, which must succeed.
fn said(command: &mut Command) -> String {
    let output = command.args(["upgrade-larch", "run"]).output().expect("run");
    let said = String::from_utf8(output.stderr).expect("text");
    assert!(output.status.success(), "{said}");
    said
}

fn warnings(said: &str) -> Vec<&str> {
    said.lines().filter(|line| line.starts_with("Warning: ")).collect()
}

/// #10230: also when the user scope is already current. What can't be moved is
/// named with its repair and undoes nothing.
#[test]
fn every_other_install_moves_with_the_user_scope_one() {
    for current in [false, true] {
        let harness = Harness::new();
        // Another plugin's row is no reason to fail, whatever it holds.
        harness.flag("foreign_row");
        let [moves, local, refuses] =
            ["moves", "it's local", "refuses"].map(|name| harness.project(name));
        fs::write(refuses.join("refuse"), "").expect("refuse");
        let old = r#"{"extraKnownMarketplaces":{"larch-local":{"source":{"source":"url","url":"https://old"}}}}"#;
        let settings = moves.join(".claude/settings.json");
        fs::write(&settings, old).expect("settings");
        fs::write(local.join(".claude/settings.local.json"), "{").expect("damaged settings");
        let gone = harness.home.join("gone");
        for (scope, directory) in [
            ("project", &moves),
            ("local", &local),
            ("project", &refuses),
            ("project", &gone),
            ("managed", &moves),
        ] {
            let name = format!("{scope}-{}", directory.file_name().expect("name").display());
            harness.other(None, &name, scope, &directory.to_string_lossy());
        }
        let mut command = harness.command();
        if current {
            harness.set_installed("2.0.0");
            command.env("CLAUDE_PLUGIN_ROOT", &harness.new_root);
        }
        let said = said(&mut command);
        assert_eq!(harness.installed_version(), "2.0.0");
        for (name, version) in [
            ("project-moves", "2.0.0"),
            ("local-it's local", "2.0.0"),
            ("project-refuses", "1.0.0"),
            ("project-gone", "1.0.0"),
            ("managed-moves", "1.0.0"),
        ] {
            assert_eq!(harness.other_version(None, name), version, "{name}");
        }
        assert!(said.contains("LARCH_RESTART_REQUIRED=true"), "{said}");
        assert_eq!(said.contains("LARCH_NEW_VERSION_INSTALLED=true"), !current);
        assert!(said.contains(&format!("project scope, {}: 1.0.0 -> 2.0.0", moves.display())));
        let warned = warnings(&said);
        let warned_of = |parts: &[&str]| {
            warned.iter().any(|line| parts.iter().all(|part| line.contains(part)))
        };
        let update = "env -u CLAUDE_CONFIG_DIR -u CLAUDE_CODE_PLUGIN_CACHE_DIR claude plugin update larch@larch-local --scope project";
        assert!(warned_of(&["refuses: claude plugin update larch@larch-local failed", "Repair: cd ", update]), "{said}");
        assert!(warned_of(&["gone: its directory is not there", "Once the directory is back: cd ", update]), "{said}");
        assert!(warned_of(&["managed scope", "larch doesn't change an install of this scope"]), "{said}");
        assert!(warned_of(&["settings.json names another source"]), "{said}");
        assert!(warned_of(&["settings.local.json could not be checked"]), "{said}");
        assert_eq!(warned.len(), 5, "{said}");
        assert!(said.trim_end().ends_with(warned.last().expect("a warning")), "{said}");
        assert_eq!(fs::read_to_string(&settings).expect("settings"), old);
        assert!(!gone.exists());
        let log = fs::read_to_string(&harness.log).expect("log");
        assert_eq!(log.matches("--preflight-release 2.0.0").count(), 1, "{log}");
    }
}

/// An upgrade that has nothing to do for the user scope proves the release
/// before it moves another install to it.
#[test]
fn no_other_install_moves_to_an_unproven_release() {
    for flag in ["fail_preflight", "skip_pin_proof"] {
        let harness = Harness::new();
        harness.set_installed("2.0.0");
        harness.flag(flag);
        let project = harness.project("project");
        harness.other(None, "project", "project", &project.to_string_lossy());
        let said = said(harness.command().env("CLAUDE_PLUGIN_ROOT", &harness.new_root));
        assert_eq!(harness.other_version(None, "project"), "1.0.0");
        assert!(!said.contains("LARCH_RESTART_REQUIRED=true"), "{said}");
        assert_eq!(warnings(&said).len(), 1, "{said}");
        assert!(warnings(&said)[0].contains("preflight"), "{said}");
    }
}

/// An update that the list no longer proves still needs a restart, and is named.
#[test]
fn a_list_that_fails_after_the_updates_hides_none_of_them() {
    let harness = Harness::new();
    harness.set_installed("2.0.0");
    harness.flag("fail_list_after_update");
    let home = fs::canonicalize(&harness.home).expect("physical");
    let refuses = harness.project("refuses");
    fs::write(refuses.join("refuse"), "").expect("refuse");
    for directory in [&home, &refuses] {
        let name = directory.file_name().expect("name").to_string_lossy();
        harness.other(None, &name, "project", &directory.to_string_lossy());
    }
    let said = said(harness.command().env("CLAUDE_PLUGIN_ROOT", &harness.new_root));
    assert!(said.contains("LARCH_RESTART_REQUIRED=true"), "{said}");
    for part in [
        "home, but the list can't be read to prove it",
        "larch was at 1.0.0 for project scope",
        "larch is installed a second time",
    ] {
        assert!(warnings(&said).iter().any(|line| line.contains(part)), "{part}: {said}");
    }
}

/// A row that is gone after its update is no success, and a foreign
/// marketplace's release isn't run, also where nothing has to move.
#[test]
fn a_lost_install_and_a_foreign_marketplace_are_named() {
    let harness = Harness::new();
    harness.set_installed("2.0.0");
    let lost = harness.project("lost");
    fs::write(lost.join("vanish"), "").expect("vanish");
    harness.other(None, "lost", "project", &lost.to_string_lossy());
    let own = harness.home.join("own");
    let root = own.join("plugins/cache/larch-local/larch/2.0.0");
    install_root(&root, "2.0.0", &harness.state, &harness.registry, &harness.log);
    fs::remove_file(root.join("bin/larch")).expect("not yet there");
    fs::write(own.join("plugins/installed_plugins.json"), "{}").expect("registry");
    fs::write(own.join("legacy"), "").expect("legacy");
    fs::write(own.join("forget"), "").expect("forget");
    harness.other(Some(&own), "user", "user", "-");
    let row = own.join("others/user");
    let current = fs::read_to_string(&row).expect("row").replace("1.0.0", "2.0.0");
    fs::write(&row, current).expect("current");
    let mut command = harness.command();
    command
        .env("CLAUDE_PLUGIN_ROOT", &harness.new_root)
        .env("CLAUDE_CONFIG_DIR", &own);
    let said = said(&mut command);
    let warned = warnings(&said);
    assert_eq!(warned.len(), 3, "{said}");
    assert!(warned[0].contains("no longer in the plugin list for project scope"), "{said}");
    assert!(warned[0].contains("plugin update larch@larch-local failed"), "{said}");
    assert!(warned[0].contains("claude plugin install larch@larch-local --scope project"), "{said}");
    assert!(!warned[0].contains("plugin uninstall"), "{said}");
    assert!(warned[1].contains("was left as it is in the plugin registry of "), "{said}");
    // No command against that marketplace, also for a row that is gone.
    assert!(warned[2].contains("no longer in the plugin list for user scope"), "{said}");
    assert!(!warned[2].contains("plugin install"), "{said}");
    assert!(!root.join("bin/larch").exists(), "{said}");
}

/// An account's own registry is named also when the list can't prove its update.
/// A row that turns unreadable isn't taken for a removal, and a pipe in place of
/// a registry isn't waited for.
#[test]
fn a_registry_that_fails_after_its_update_is_not_taken_for_empty() {
    for flag in ["fail_list_after_update", "damage_rows_after_update"] {
        let harness = Harness::new();
        harness.set_installed("2.0.0");
        harness.flag(flag);
        let own = harness.home.join("own");
        let root = own.join("plugins/cache/larch-local/larch/2.0.0");
        install_root(&root, "2.0.0", &harness.state, &harness.registry, &harness.log);
        fs::remove_file(root.join("bin/larch")).expect("not yet there");
        fs::write(own.join("plugins/installed_plugins.json"), "{}").expect("registry");
        harness.other(Some(&own), "user", "user", "-");
        let pipe = harness.home.join("pipe");
        fs::create_dir_all(pipe.join("plugins")).expect("plugins");
        let made = std::process::Command::new("/usr/bin/mkfifo") // lint-subprocess-via-runner: ok test-only pipe
            .arg(pipe.join("plugins/installed_plugins.json"))
            .status();
        assert!(made.expect("mkfifo").success());
        let directory = harness.home.join(".config/larch");
        fs::create_dir_all(&directory).expect("directory");
        fs::write(
            directory.join("larch.toml"),
            "[accounts.own]\nclaude = \"~/own\"\n[accounts.pipe]\nclaude = \"~/pipe\"\n",
        )
        .expect("accounts");
        let said = said(harness.command().env("CLAUDE_PLUGIN_ROOT", &harness.new_root));
        assert!(said.contains("LARCH_RESTART_REQUIRED=true"), "{flag}: {said}");
        assert!(!said.contains("plugin install larch"), "{flag}: {said}");
        let warned = warnings(&said);
        assert!(warned.iter().any(|line| line.contains("not a regular file")), "{flag}: {said}");
        assert!(warned.iter().any(|line| line.contains("executable is not installed in")), "{flag}: {said}");
        assert_eq!(warned.len(), 4, "{said}");
        if flag == "damage_rows_after_update" {
            let named = "not readable in the plugin list";
            assert!(warned.iter().any(|line| line.contains(named)), "{said}");
        }
    }
}

/// #10229: the entry moves like any other, and its repair is named until it is
/// gone. Another directory's entry is never named so.
#[test]
fn an_install_for_the_home_directory_is_named_with_its_repair() {
    let harness = Harness::new();
    let home = fs::canonicalize(&harness.home).expect("physical");
    harness.other(None, "home", "project", &home.to_string_lossy());
    let project = harness.project("project");
    harness.other(None, "project", "project", &project.to_string_lossy());
    let said = said(&mut harness.command());
    let claude = "env -u CLAUDE_CONFIG_DIR -u CLAUDE_CODE_PLUGIN_CACHE_DIR claude plugin";
    let repair = format!("Repair: cd ~ && {claude} uninstall larch@larch-local --scope project && {claude} enable larch@larch-local --scope user");
    assert_eq!(said.matches(&repair).count(), 1, "{said}");
    assert_eq!(warnings(&said).len(), 1, "{said}");
    assert_eq!(harness.other_version(None, "home"), "2.0.0");
}

/// Nothing is run in the cache of that registry, whatever is in it.
#[test]
fn the_registry_of_another_account_is_upgraded_and_nothing_in_it_is_run() {
    for (state, warned) in [
        ("whole", ""),
        ("no-executable", "Install it in a terminal outside Claude Code: CLAUDE_PLUGIN_ROOT="),
        ("fail-late", "Install it in a terminal outside Claude Code: CLAUDE_PLUGIN_ROOT="),
        ("unmoved", "the update did not move it"),
        ("other-release", "does not hold larch 2.0.0 whole"),
        ("linked-scripts", "does not hold larch 2.0.0 whole"),
        ("linked-bin", "does not hold larch 2.0.0 whole"),
        ("linked-plugins", "does not hold larch 2.0.0 whole"),
        ("legacy", "its marketplace larch-local is not https://"),
    ] {
        let harness = Harness::new();
        let own = harness.home.join("own");
        let root = own.join("plugins/cache/larch-local/larch/2.0.0");
        let ran = own.join("ran");
        install_root(&root, "2.0.0", &harness.state, &harness.registry, &ran);
        fs::write(own.join("plugins/installed_plugins.json"), "{}").expect("registry");
        match state {
            // The update of "fail-late" moves it and fails all the same, that of
            // "unmoved" succeeds and leaves it.
            "no-executable" | "fail-late" | "unmoved" => {
                fs::remove_file(root.join("bin/larch")).expect("not yet there");
            }
            "linked-scripts" | "linked-bin" | "linked-plugins" => {
                fs::remove_file(root.join("bin/larch")).expect("not yet there");
                let from = match state {
                    "linked-scripts" => root.join("scripts"),
                    "linked-bin" => root.join("bin"),
                    _ => own.join("plugins/cache"),
                };
                let to = own.join("elsewhere");
                fs::rename(&from, &to).expect("moved");
                std::os::unix::fs::symlink(&to, &from).expect("link");
            }
            "other-release" => {
                fs::remove_file(root.join("bin/larch")).expect("not yet there");
                let manifest = root.join(".claude-plugin/plugin.json");
                fs::write(manifest, r#"{"version":"1.0.0"}"#).expect("manifest");
            }
            "legacy" => fs::write(own.join("legacy"), "").expect("legacy"),
            _ => {}
        }
        // One without a registry, one that shares the default account's whole
        // directory, and one that shares the registry's file alone.
        let [shared, linked] = ["shared", "linked"].map(|name| harness.home.join(name));
        fs::create_dir_all(&shared).expect("shared");
        fs::create_dir_all(linked.join("plugins")).expect("linked");
        std::os::unix::fs::symlink(harness.home.join(".claude/plugins"), shared.join("plugins"))
            .expect("link");
        std::os::unix::fs::symlink(&harness.registry, linked.join("plugins/installed_plugins.json"))
            .expect("link");
        let directory = harness.home.join(".config/larch");
        fs::create_dir_all(&directory).expect("directory");
        let accounts = ["own", "shared", "linked", "without"]
            .map(|label| format!("[accounts.{label}]\nclaude = \"~/{label}\"\n"));
        fs::write(directory.join("larch.toml"), accounts.concat()).expect("accounts");
        harness.other(Some(&own), "user", "user", "-");
        let project = harness.project("project");
        harness.other(Some(&own), "project", "project", &project.to_string_lossy());
        for directory in [&own, &project] {
            fs::write(directory.join(state), "").expect("what the update does");
        }
        let mut command = harness.command();
        // Current for the user, so the fake keeps a registry linked to.
        harness.set_installed("2.0.0");
        command
            .env("CLAUDE_PLUGIN_ROOT", &harness.new_root)
            .env("CLAUDE_CODE_PLUGIN_CACHE_DIR", "/elsewhere");
        let said = said(&mut command);
        let warned_of = warnings(&said);
        assert_eq!(warned_of.is_empty(), warned.is_empty(), "{state}: {said}");
        let (failed, others): (Vec<&str>, Vec<_>) =
            warned_of.iter().partition(|line| line.contains("although this went wrong"));
        assert_eq!(failed.len(), if state == "fail-late" { 2 } else { 0 }, "{state}: {said}");
        assert!(others.iter().all(|line| line.contains(warned)), "{state}: {said}");
        assert!(said.contains("user scope, in the plugin registry of "), "{said}");
        let stays = ["legacy", "unmoved"].contains(&state);
        let version = if stays { "1.0.0" } else { "2.0.0" };
        for name in ["user", "project"] {
            assert_eq!(harness.other_version(Some(&own), name), version, "{state}");
        }
        assert_eq!(root.join("bin/larch").exists(), ["whole", "legacy"].contains(&state), "{state}");
        let log = fs::read_to_string(&harness.log).expect("log");
        assert!(!ran.exists(), "{state}: {said}");
        assert!(!log.contains("claude with another cache"), "{log}");
        for other in ["shared", "linked", "without"] {
            assert!(!log.contains(&format!("claude under {}", harness.home.join(other).display())));
        }
    }
}

/// The rollback check compares the registry, so nothing else moves before the
/// user-scope result is final.
#[test]
fn a_failed_upgrade_leaves_every_other_install() {
    let harness = Harness::new();
    harness.flag("fail_bootstrap_2.0.0");
    let project = harness.project("project");
    harness.other(None, "project", "project", &project.to_string_lossy());
    harness.command().args(["upgrade-larch", "run"]).assert().failure();
    assert_eq!(harness.installed_version(), "1.0.0");
    assert_eq!(harness.other_version(None, "project"), "1.0.0");
    let log = fs::read_to_string(&harness.log).expect("log");
    assert!(!log.contains("--scope"), "{log}");
}

/// A launcher edited otherwise is named, and stops nothing.
#[test]
fn an_upgrade_has_existing_launchers_refuse_the_home_directory() {
    let harness = Harness::new();
    let launchers = harness.home.join(".local/bin");
    fs::create_dir_all(&launchers).expect("directory");
    let edited = format!("{EARLIER_LAUNCHER}# mine\n");
    fs::write(launchers.join("claude-own"), EARLIER_LAUNCHER).expect("launcher");
    fs::write(launchers.join("claude-edited"), &edited).expect("launcher");
    let said = said(&mut harness.command());
    assert!(said.contains("~/.local/bin/claude-own was updated"), "{said}");
    assert!(warnings(&said)[0].contains("~/.local/bin/claude-edited may still start"), "{said}");
    let read = |name: &str| fs::read_to_string(launchers.join(name)).expect("launcher");
    assert!(read("claude-own").contains("[ . -ef \"$HOME\" ]"));
    assert_eq!(read("claude-edited"), edited);
}

/// As larch 61.3.0 wrote it.
pub const EARLIER_LAUNCHER: &str = r#"#!/bin/sh
# Written by larch. Change accounts with larch-accounts.
unset ANTHROPIC_API_KEY ANTHROPIC_AUTH_TOKEN ANTHROPIC_AWS_API_KEY ANTHROPIC_BASE_URL CLAUDE_CODE_OAUTH_REFRESH_TOKEN CLAUDE_CODE_OAUTH_TOKEN CLAUDE_CODE_USE_ANTHROPIC_AWS CLAUDE_CODE_USE_BEDROCK CLAUDE_CODE_USE_FOUNDRY CLAUDE_CODE_USE_VERTEX CLAUDE_CONFIG_DIR CODEX_ACCESS_TOKEN CODEX_API_KEY CODEX_HOME CURSOR_API_ENDPOINT CURSOR_API_KEY CURSOR_API_KEY_FILE CURSOR_AUTH_TOKEN CURSOR_AUTH_TOKEN_FILE GROK_BUILD_API_KEY LARCH_ACCOUNT LARCH_ACCOUNTS_DOCUMENT OPENAI_API_KEY OPENAI_BASE_URL
export CLAUDE_CONFIG_DIR='/u/own'
export CLAUDE_CODE_PLUGIN_CACHE_DIR="$HOME/.claude/plugins"
exec claude "$@"
"#;

fn install_root(root: &Path, version: &str, state: &Path, registry: &Path, log: &Path) {
    fs::create_dir_all(root.join(".claude-plugin")).expect("manifest dir");
    fs::create_dir_all(root.join("scripts")).expect("scripts dir");
    fs::create_dir_all(root.join("bin")).expect("bin dir");
    fs::write(
        root.join(".claude-plugin/plugin.json"),
        format!(r#"{{"version":"{version}"}}"#),
    )
    .expect("manifest");
    let binary = identity_script(version, log);
    write_program(&root.join("bin-template"), &binary);
    write_program(&root.join("bin/larch"), &binary);
    write_program(
        &root.join("scripts/larch.sh"),
        &bootstrap_script(root, version, state, registry, log),
    );
}

fn identity_script(version: &str, log: &Path) -> String {
    format!(
        "#!/bin/sh\nprintf 'binary %s\\n' \"$*\" >> '{}'\nprintf '{{\"schema_version\":1,\"version\":\"{version}\",\"target\":\"test-target\"}}\\n'\n",
        log.display()
    )
}

fn bootstrap_script(
    root: &Path,
    version: &str,
    state: &Path,
    registry: &Path,
    log: &Path,
) -> String {
    format!(
        r#"#!/bin/sh
printf 'bootstrap %s\n' "$*" >> '{log}'
[ -z "${{GH_TOKEN:-}}" ] || printf 'bootstrap-gh-token-present\n' >> '{log}'
[ -z "${{GITHUB_TOKEN:-}}" ] || printf 'bootstrap-gh-token-present\n' >> '{log}'
[ -z "${{GH_CONFIG_DIR:-}}" ] || printf 'bootstrap-gh-config-present\n' >> '{log}'
case "${{1:-}}" in
  --latest-stable-version) printf 'LARCH_STABLE_VERSION=2.0.0\n' ;;
  --preflight-release)
    [ ! -f '{state}/fail_preflight' ] || exit 1
    [ -f '{state}/skip_pin_proof' ] || printf 'LARCH_PREFLIGHT_PIN_VERIFIED=true\n'
    printf 'LARCH_PREFLIGHT_VERSION=%s\n' "$2"
    ;;
  bootstrap)
    [ ! -f '{state}/registry_drift_{version}' ] || printf '\n' >> '{registry}'
    [ ! -f '{state}/fail_bootstrap_{version}' ] || exit 1
    if [ -f '{state}/hold_bootstrap_{version}' ]; then
      echo $$ > '{state}/held.tmp'
      /bin/mv '{state}/held.tmp' '{state}/held.pid'
      exec /bin/sleep 60
    fi
    if [ ! -x '{root}/bin/larch' ]; then
      /bin/ln '{root}/bin-template' '{root}/bin/larch'
      /bin/cp '{root}/bin-template.text' '{root}/bin/larch.text'
    fi
    exec '{root}/bin/larch' "$@"
    ;;
esac
"#,
        log = log.display(),
        state = state.display(),
        registry = registry.display(),
        root = root.display()
    )
}

fn registry_document(version: &str, root: &Path) -> String {
    format!(
        r#"{{"version":2,"plugins":{{"larch@larch-local":[{{"scope":"user","installPath":"{}","version":"{version}"}}]}}}}"#,
        root.display()
    )
}

fn claude_script(
    state: &Path,
    registry: &Path,
    log: &Path,
    old_root: &Path,
    new_root: &Path,
) -> String {
    format!(
        r#"#!/bin/sh
printf 'claude %s\n' "$*" >> '{log}'
[ -z "$CLAUDE_CONFIG_DIR" ] || echo "claude under $CLAUDE_CONFIG_DIR" >> '{log}'
rows='{state}/others'
[ -z "$CLAUDE_CONFIG_DIR" ] || rows="$CLAUDE_CONFIG_DIR/others"
[ -z "$CLAUDE_CODE_PLUGIN_CACHE_DIR" ] || echo 'claude with another cache' >> '{log}'
if [ "$*" = 'plugin list --json' ] && [ -f '{state}/fail_list_after_update' ] && [ -f '{state}/updated' ]; then exit 1; fi
others=''
for row in "$rows"/*; do
  [ -f "$row" ] || continue
  {{ read -r scope; read -r directory; read -r version; }} < "$row"
  if [ "$*" = "plugin update larch@larch-local --scope $scope" ]; then
    here="$(pwd -P)"
    [ "$scope" != user ] || directory="$(cd "$CLAUDE_CONFIG_DIR" && pwd -P)"
    if [ "$here" = "$directory" ] && {{ [ -z "$CLAUDE_CONFIG_DIR" ] || [ -f "$CLAUDE_CONFIG_DIR/refreshed" ]; }}; then
      [ ! -e "$directory/refuse" ] || exit 1
      [ ! -e "$directory/vanish" ] || {{ rm "$row"; exit 1; }}
      : > '{state}/updated'
      [ ! -e "$directory/unmoved" ] || exit 0
      printf '%s\n%s\n2.0.0\n' "$scope" "$directory" > "$row"
      [ ! -e "$directory/fail-late" ] || exit 1
    fi
  fi
  if [ "$version" = 2.0.0 ]; then root='{new_root}'; else root='{old_root}'; fi
  [ -z "$CLAUDE_CONFIG_DIR" ] || root="$CLAUDE_CONFIG_DIR/plugins/cache/larch-local/larch/$version"
  [ ! -f '{state}/damage_rows_after_update' ] || [ ! -f '{state}/updated' ] || root='x","projectPath":7,"y":"'
  project=",\"projectPath\":\"$directory\""
  [ "$scope" != user ] || project=''
  others="$others,{{\"id\":\"larch@larch-local\",\"version\":\"$version\",\"scope\":\"$scope\",\"installPath\":\"$root\"$project}}"
done
if [ -n "$CLAUDE_CONFIG_DIR" ]; then
  case "$*" in
    'plugin list --json')
      printf '[%s]\n' "${{others#,}}"
      [ ! -e "$CLAUDE_CONFIG_DIR/forget" ] || rm "$rows"/* ;;
    'plugin marketplace update larch-local') : > "$CLAUDE_CONFIG_DIR/refreshed" ;;
    'plugin marketplace list --json')
      [ -f "$CLAUDE_CONFIG_DIR/legacy" ] && url=legacy || url='{source}'
      printf '[{{"name":"larch-local","source":"url","url":"%s"}}]\n' "$url" ;;
  esac
  exit 0
fi
installed="$(/usr/bin/sed -n 's/.*"version":"\([^"]*\)".*/\1/p' '{registry}' 2>/dev/null)"
case "$*" in
  'plugin list --json')
    [ ! -f '{state}/fail_list' ] || exit 1
    if [ "$installed" = 2.0.0 ]; then root='{new_root}'; else root='{old_root}'; fi
    scope_user=',"scope":"user"'
    [ ! -f '{state}/unscoped_rows' ] || scope_user=''
    entries="{{\"id\":\"larch@larch-local\",\"version\":\"$installed\"$scope_user,\"installPath\":\"$root\"}}"
    if [ -f '{state}/ambiguous' ]; then
      entries="$entries,{{\"id\":\"larch@larch-local\",\"version\":\"$installed\"$scope_user,\"installPath\":\"$root/other\"}}"
    fi
    if [ -f '{state}/user_scope_conflict' ]; then
      entries="$entries,{{\"id\":\"larch@larch-local\",\"version\":\"9.9.9\"$scope_user,\"installPath\":\"$root/conflict\"}}"
    fi
    [ ! -f '{state}/foreign_row' ] || entries="$entries,{{\"id\":\"other@market\",\"projectPath\":7,\"version\":7,\"installPath\":7,\"scope\":7}}"
    if [ -f '{state}/project_scope_pin' ]; then
      entries="$entries,{{\"id\":\"larch@larch-local\",\"version\":\"1.0.0\",\"scope\":\"project\",\"installPath\":\"{old_root}\",\"projectPath\":\"{state}/other-clone\"}}"
    fi
    if [ -f '{state}/project_scope_pin_latest' ]; then
      entries="$entries,{{\"id\":\"larch@larch-local\",\"version\":\"2.0.0\",\"scope\":\"project\",\"installPath\":\"{state}/other-clone/plugin\",\"projectPath\":\"{state}/other-clone\"}}"
    fi
    if [ -f '{state}/project_scope_pin_unscoped' ]; then
      entries="$entries,{{\"id\":\"larch@larch-local\",\"version\":\"1.0.0\",\"installPath\":\"{old_root}\",\"projectPath\":\"{state}/other-clone\"}}"
    fi
    printf '[%s]\n' "$entries$others"
    ;;
  'plugin marketplace list --json')
    if [ "$(/bin/cat '{state}/marketplace')" = remote ]; then
      printf '[{{"name":"larch-local","source":"url","url":"{source}"}}]\n'
    else
      printf '[{{"name":"larch-local","source":"github","url":"legacy"}}]\n'
    fi
    ;;
  'plugin marketplace update larch-local') [ ! -f '{state}/fail_refresh' ] || exit 1 ;;
  'plugin marketplace remove larch-local') : ;;
  'plugin marketplace add {source}') printf remote > '{state}/marketplace' ;;
  'plugin update larch@larch-local'|'plugin install larch@larch-local')
    [ ! -f '{state}/fail_install' ] || exit 7
    /bin/mkdir '{state}/installing' || printf 'overlap\n' >> '{log}'
    [ ! -f '{state}/slow_install' ] || /bin/sleep 1
    /bin/rmdir '{state}/installing'
    desired="$(/bin/cat '{state}/desired')"
    other=''
    [ ! -f '{state}/foreign_entry' ] || other='"other@market":[],'
    row=''
    [ ! -f '{state}/project_row' ] || row='{{"scope":"project","projectPath":"/a-project","version":"1.0.0"}},'
    if [ "$desired" = 2.0.0 ]; then root='{new_root}'; else root='{old_root}'; fi
    printf '{{"version":2,"plugins":{{%s"larch@larch-local":[%s{{"scope":"user","installPath":"%s","version":"%s"}}]}}}}' "$other" "$row" "$root" "$desired" > '{registry}'
    if [ -f '{state}/registry_linked' ]; then
      /bin/mv '{registry}' '{state}/registry' && /bin/ln -s '{state}/registry' '{registry}'
    fi
    [ ! -f '{state}/fail_install_after_write' ] || exit 7
    if [ -f '{state}/hold_install_after_write' ]; then
      echo $$ > '{state}/held.tmp'
      /bin/mv '{state}/held.tmp' '{state}/held.pid'
      exec /bin/sleep 60
    fi
    ;;
  'plugin list') printf 'larch@larch-local %s\n' "$installed" ;;
esac
"#,
        log = log.display(),
        state = state.display(),
        registry = registry.display(),
        old_root = old_root.display(),
        new_root = new_root.display(),
        source = SOURCE
    )
}
