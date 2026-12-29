//! The larch installs beside the default account's user-scope one: those of a
//! project or a local scope, and those in the registry of another account.
//!
//! They are moved once the user-scope result is final, so that its rollback
//! never meets their changes, and only to a release that the preflight proved.
//! What can't be moved ends in a warning and leaves that result as it is.

use super::{
    Context, INSTALLED_REGISTRY_RELATIVE, LARCH_ID, MARKETPLACE_SOURCE, USER_SCOPE,
    proven_by_preflight, real_directory, relay,
};
use crate::accounts::{read_regular, read_source};
use larch_core::{
    account_vendors,
    accounts::{AccountRole, AccountsFault, CLAUDE_CONFIG_DIR_ENV, parse_accounts},
    shell_quote,
};
use serde::Deserialize;
use serde_json::Value;
use std::{
    env, fs, io,
    os::unix::fs::MetadataExt as _,
    path::{Path, PathBuf},
};

const REGISTRY: &str = "plugins/installed_plugins.json";
const LARCH_CACHE: &str = "plugins/cache/larch-local/larch";
/// Points `claude` at another registry than its configuration's own.
const PLUGIN_CACHE_ENV: &str = "CLAUDE_CODE_PLUGIN_CACHE_DIR";
const SETTINGS_BYTES: u64 = 1024 * 1024;
const REGISTRY_BYTES: u64 = 16 * 1024 * 1024;

/// What became of the other installs.
#[derive(Default)]
pub(super) struct Others {
    /// Whether one of them moved to another version.
    pub moved: bool,
    warnings: Vec<String>,
    /// The release directories whose executable was looked at.
    verified: Vec<PathBuf>,
}

/// An install before the updates, and what came of the attempt to move it.
struct Earlier {
    install: Install,
    tried: Option<Result<(), Refusal>>,
}

/// One larch install of a registry.
#[derive(Deserialize)]
struct Install {
    scope: Option<String>,
    version: Option<String>,
    #[serde(rename = "installPath")]
    root: Option<PathBuf>,
    #[serde(rename = "projectPath")]
    project_path: Option<PathBuf>,
}

/// One registry: another account's Claude configuration, or none for the
/// shared one.
#[derive(Clone, Copy)]
struct Registry<'a>(Option<&'a Path>);

/// The larch installs of a registry, and why others can't be read.
struct Listed {
    installs: Vec<Install>,
    faults: Vec<String>,
}

/// Why an install was not moved, and what to do about it.
#[derive(Clone)]
struct Refusal {
    why: String,
    /// Whether the driver has to be run again, and `claude` alone won't do.
    again: bool,
}

/// The release to move the installs to.
struct Target<'a> {
    version: &'a str,
    /// The root to prove it with, until that is done. The shared marketplace
    /// was refreshed when it was proven before.
    unproven: Option<&'a Path>,
    proof: Option<Result<(), String>>,
}

impl Target<'_> {
    fn prove(&mut self, context: &Context<'_>) -> Result<(), String> {
        let (version, unproven) = (self.version, self.unproven);
        let proof = self.proof.get_or_insert_with(|| {
            let Some(root) = unproven else {
                return Ok(());
            };
            match proven_by_preflight(context, root, version) {
                Ok((true, true)) => Ok(()),
                Ok(_) => Err(format!("the release preflight did not verify {version}")),
                Err(failure) => Err(failure.message),
            }
        });
        proof.clone()
    }
}

/// Bring every other install larch finds to `version`. `unproven` is the root
/// whose bootstrap proves that release first, where this upgrade hasn't yet.
pub(super) fn upgrade(context: &Context<'_>, version: &str, unproven: Option<&Path>) -> Others {
    let mut others = Others::default();
    let mut target = Target {
        version,
        unproven,
        proof: None,
    };
    others.upgrade_registry(context, Registry(None), &mut target);
    let session = env::var_os(CLAUDE_CONFIG_DIR_ENV).map(PathBuf::from);
    let (configs, faults) = other_registries(&context.home, session);
    for config in &configs {
        others.upgrade_registry(context, Registry(Some(config)), &mut target);
    }
    let unchecked = |why| format!("an account was not checked for larch installs: {why}");
    others.warnings.extend(faults.into_iter().map(unchecked));
    others
}

/// The Claude configurations larch knows that have a plugin registry of their
/// own: those of the accounts, and the `session`'s. Then why others can't be
/// looked at.
fn other_registries(home: &Path, session: Option<PathBuf>) -> (Vec<PathBuf>, Vec<String>) {
    let mut configs: Vec<PathBuf> = session
        .filter(|config| config.is_absolute())
        .into_iter()
        .collect();
    let mut faults = Vec::new();
    match account_configs(home) {
        Ok(accounts) => configs.extend(accounts),
        Err(why) => faults.push(why),
    }
    let mut seen: Vec<_> = file_identity(&home.join(INSTALLED_REGISTRY_RELATIVE))
        .into_iter()
        .collect();
    configs.retain(|config| {
        let path = config.join(REGISTRY);
        match fs::metadata(&path) {
            Ok(registry) => {
                let registry = (registry.dev(), registry.ino());
                let is_new = !seen.contains(&registry);
                seen.push(registry);
                is_new
            }
            Err(error) => {
                if error.kind() != io::ErrorKind::NotFound {
                    faults.push(format!("{}: {error}", path.display()));
                }
                false
            }
        }
    });
    (configs, faults)
}

/// The Claude configurations of the accounts in `larch.toml`.
fn account_configs(home: &Path) -> Result<Vec<PathBuf>, String> {
    let vendors = account_vendors();
    let Some(source) = read_source(home).map_err(|error| error.for_operator())? else {
        return Ok(Vec::new());
    };
    let document = parse_accounts(&source, home, &vendors).map_err(|faults| {
        let faults: Vec<_> = faults.iter().map(AccountsFault::for_operator).collect();
        faults.join("; ")
    })?;
    let hosts = vendors.iter().filter(|it| it.role() == AccountRole::Host);
    Ok(hosts
        .flat_map(|host| {
            let homes = document.entries.iter();
            homes.filter_map(|entry| entry.homes.get(host.key()).cloned())
        })
        .collect())
}

/// The installs among larch's `rows`. One that can't be read hides no other.
fn parse_rows(rows: Vec<Value>) -> Listed {
    let mut listed = Listed {
        installs: Vec::new(),
        faults: Vec::new(),
    };
    for row in rows {
        match serde_json::from_value(row) {
            Ok(install) => listed.installs.push(install),
            Err(error) => listed.faults.push(error.to_string()),
        }
    }
    listed
}

impl Registry<'_> {
    /// `claude` for this registry, whatever the shell it is run in has set.
    fn claude(self) -> String {
        self.0.map_or_else(
            || format!("env -u {CLAUDE_CONFIG_DIR_ENV} -u {PLUGIN_CACHE_ENV} claude"),
            |config| {
                let config = shell_quote(&config.to_string_lossy());
                format!("env -u {PLUGIN_CACHE_ENV} {CLAUDE_CONFIG_DIR_ENV}={config} claude")
            },
        )
    }

    /// Its installs that the driver doesn't move itself. Rows without any scope
    /// in the shared registry are of the user scope.
    fn installs(self, context: &Context<'_>) -> Result<Listed, String> {
        let mut rows: Vec<Value> = serde_json::from_slice(&context.plugin_list(self.0)?)
            .map_err(|error| format!("the plugin list: {error}"))?;
        rows.retain(|row| row.get("id").and_then(Value::as_str) == Some(LARCH_ID));
        let mut listed = parse_rows(rows);
        if self.0.is_none() {
            let scoped = listed
                .installs
                .iter()
                .any(|install| install.scope.is_some());
            listed
                .installs
                .retain(|install| scoped && install.scope.as_deref() != Some(USER_SCOPE));
        }
        Ok(listed)
    }

    /// The commands that remove an install for the home directory and leave
    /// larch enabled for the default account, whose settings the removal
    /// changes.
    fn home_repair(self, scope: &str) -> String {
        format!(
            "cd ~ && {} plugin uninstall {LARCH_ID} --scope {scope} && {} plugin enable {LARCH_ID} --scope {USER_SCOPE}",
            self.claude(),
            Registry(None).claude()
        )
    }
}

impl Install {
    fn at(&self) -> &str {
        self.version.as_deref().unwrap_or("an unknown version")
    }

    fn is_same(&self, other: &Self) -> bool {
        self.scope == other.scope && self.project_path == other.project_path
    }

    /// The scope and the directory to update this install with.
    fn place<'a>(&'a self, registry: Registry<'a>) -> Result<(&'a str, &'a Path), String> {
        match self.scope.as_deref() {
            Some(USER_SCOPE) => registry
                .0
                .map(|config| (USER_SCOPE, config))
                .ok_or_else(|| "it is the user-scope install".to_owned()),
            Some(scope @ ("project" | "local")) => {
                let directory = self
                    .project_path
                    .as_deref()
                    .filter(|directory| directory.is_absolute())
                    .ok_or("the plugin registry names no directory for it")?;
                Ok((scope, directory))
            }
            _ => Err(
                "larch doesn't change an install of this scope; whoever set it up has to update it"
                    .to_owned(),
            ),
        }
    }

    /// Whether it is for the home directory as a project (#10229).
    fn is_for_home(&self, home: &Path) -> bool {
        matches!(self.scope.as_deref(), Some("project" | "local"))
            && self.project_path.as_deref().is_some_and(|directory| {
                directory.is_absolute()
                    && file_identity(directory).is_some_and(|it| file_identity(home) == Some(it))
            })
    }

    fn shown(&self, registry: Registry<'_>) -> String {
        let scope = self.scope.as_deref().unwrap_or("unknown");
        let directory = self
            .project_path
            .as_ref()
            .map_or_else(String::new, |path| format!(", {}", path.display()));
        let held_in = registry.0.map_or_else(String::new, |config| {
            format!(", in the plugin registry of {}", config.display())
        });
        format!("{scope} scope{directory}{held_in}")
    }

    /// How to bring it to the release, where larch may: to install it anew if
    /// `anew`, else by an update.
    fn repair(&self, registry: Registry<'_>, anew: bool) -> String {
        let Ok((scope, directory)) = self.place(registry) else {
            return String::new();
        };
        let claude = registry.claude();
        let when = if directory.is_dir() {
            "Repair"
        } else {
            "Once the directory is back"
        };
        let commands = if anew {
            format!(
                "{claude} plugin uninstall {LARCH_ID} --scope {scope} && {claude} plugin install {LARCH_ID} --scope {scope}"
            )
        } else {
            format!(
                "{claude} plugin marketplace update larch-local && {claude} plugin update {LARCH_ID} --scope {scope}"
            )
        };
        // The driver also verifies the executable in a registry's own cache.
        let then = registry.0.map_or("", |_| ". Then run /upgrade-larch again");
        format!(
            " {when}: cd {} && {commands}{then}",
            shell_quote(&directory.to_string_lossy())
        )
    }

    fn repair_after(&self, registry: Registry<'_>, refusal: &Refusal) -> String {
        if refusal.again {
            " Run /upgrade-larch again once that is solved.".to_owned()
        } else {
            self.repair(registry, false)
        }
    }

    fn update(&self, context: &Context<'_>, registry: Registry<'_>) -> Result<(), String> {
        let (scope, directory) = self.place(registry)?;
        if !directory.is_dir() {
            return Err("its directory is not there, and larch doesn't create it".to_owned());
        }
        let arguments = ["plugin", "update", LARCH_ID, "--scope", scope];
        succeed(context, &arguments, directory, registry)
    }
}

fn succeed(
    context: &Context<'_>,
    arguments: &[&str],
    directory: &Path,
    registry: Registry<'_>,
) -> Result<(), String> {
    let output = context
        .claude_in(arguments, directory, registry.0)
        .map_err(|failure| failure.message)?;
    relay(&output);
    if output.status().success() {
        Ok(())
    } else {
        Err(format!("claude {} failed", arguments[..3].join(" ")))
    }
}

impl Others {
    /// Name last what the operator has to look at.
    pub(super) fn warn(&self) {
        for warning in &self.warnings {
            eprintln!("Warning: {warning}");
        }
    }

    fn upgrade_registry(
        &mut self,
        context: &Context<'_>,
        registry: Registry<'_>,
        target: &mut Target<'_>,
    ) {
        let of = registry.0.map_or_else(String::new, |config| {
            format!(" in the plugin registry of {}", config.display())
        });
        let listed = match registry.installs(context) {
            Ok(listed) => listed,
            Err(why) => {
                self.warnings.push(format!(
                    "the other larch installs{of} can't be read: {why}. Run /upgrade-larch again."
                ));
                return;
            }
        };
        for fault in listed.faults {
            self.warnings
                .push(format!("a larch install{of} can't be read: {fault}"));
        }
        let before = listed.installs;
        if before.is_empty() {
            return;
        }
        let version = target.version;
        let is_old = |install: &Install| install.version.as_deref() != Some(version);
        // Nothing of a registry with a foreign marketplace is run or changed.
        let trusted = trust(context, registry);
        let movable = |it: &Install| is_old(it) && it.place(registry).is_ok();
        let ready = if before.iter().any(movable) {
            trusted
                .clone()
                .and_then(|()| prepare(context, registry, target))
        } else {
            Ok(())
        };
        let mut earlier: Vec<Earlier> = before
            .into_iter()
            .map(|install| {
                let tried = is_old(&install).then(|| {
                    install
                        .place(registry)
                        .map_err(|why| Refusal { why, again: false })?;
                    ready.clone()?;
                    let updated = install.update(context, registry);
                    updated.map_err(|why| Refusal { why, again: false })
                });
                Earlier { install, tried }
            })
            .collect();
        eprintln!("Other larch installs{of}:");
        let after = match registry.installs(context) {
            Ok(after) => after.installs,
            Err(why) => {
                self.report_unread(context, registry, &earlier, &why);
                return;
            }
        };
        for install in &after {
            // Each row of the list stands for one of the earlier ones.
            let was = earlier.iter().position(|was| was.install.is_same(install));
            let was = was.map(|place| earlier.remove(place));
            let shown = install.shown(registry);
            let gone = install
                .project_path
                .as_deref()
                .is_some_and(|it| !it.is_dir());
            let gone = if gone {
                " (its directory is not there)"
            } else {
                ""
            };
            let from = was.as_ref().map_or("none", |was| was.install.at());
            eprintln!("  {shown}: {from} -> {}{gone}", install.at());
            self.moved |= from != install.at();
            if is_old(install) {
                let refusal = was
                    .and_then(|was| was.tried?.err())
                    .unwrap_or_else(|| Refusal {
                        why: "the update did not move it".to_owned(),
                        again: false,
                    });
                self.stays(install, registry, &refusal);
            } else if let Err(refusal) = &trusted {
                self.warnings.push(format!(
                    "the larch executable for {shown} was not verified: {}.",
                    refusal.why
                ));
            } else if install.place(registry).is_ok() {
                self.verify_executable(context, registry, install, version);
            }
            self.check_directory(context, install, registry);
        }
        for Earlier { install, tried } in earlier {
            let refusal = tried.and_then(Result::err);
            let why = refusal.map_or_else(String::new, |refusal| format!(" ({})", refusal.why));
            self.moved = true;
            self.warnings.push(format!(
                "larch is no longer in the plugin list for {}{why}.{}",
                install.shown(registry),
                install.repair(registry, true)
            ));
            self.check_directory(context, &install, registry);
        }
    }

    fn stays(&mut self, install: &Install, registry: Registry<'_>, refusal: &Refusal) {
        self.warnings.push(format!(
            "larch stays at {} for {}: {}.{}",
            install.at(),
            install.shown(registry),
            refusal.why,
            install.repair_after(registry, refusal)
        ));
    }

    /// Say what is known although the list can't be read again.
    fn report_unread(
        &mut self,
        context: &Context<'_>,
        registry: Registry<'_>,
        earlier: &[Earlier],
        why: &str,
    ) {
        for Earlier { install, tried } in earlier {
            let shown = install.shown(registry);
            match tried {
                Some(Ok(())) => {
                    eprintln!("  {shown}: {} -> not known", install.at());
                    self.moved = true;
                    self.warnings.push(format!(
                        "larch was updated for {shown}, but the list can't be read to prove it: {why}. Run /upgrade-larch again."
                    ));
                }
                Some(Err(refusal)) => self.stays(install, registry, refusal),
                None => eprintln!("  {shown}: {}", install.at()),
            }
            self.check_directory(context, install, registry);
        }
    }

    /// Report what larch leaves to the operator in a project's directory.
    fn check_directory(
        &mut self,
        context: &Context<'_>,
        install: &Install,
        registry: Registry<'_>,
    ) {
        if install.is_for_home(&context.home) {
            let scope = install.scope.as_deref().unwrap_or_default();
            self.warnings.push(format!(
                "larch is installed a second time, for your home directory as a project ({}). A session of another account in that directory causes this. Repair: {}",
                install.shown(registry),
                registry.home_repair(scope)
            ));
            return;
        }
        let Some(directory) = install.project_path.as_deref() else {
            return;
        };
        for name in ["settings.json", "settings.local.json"] {
            let path = directory.join(".claude").join(name);
            let warning = match names_old_marketplace(&path) {
                Ok(false) => continue,
                Ok(true) => format!(
                    "{} names another source for the marketplace larch-local than {MARKETPLACE_SOURCE}. larch doesn't edit a project's settings; see Upgrade in docs/installation-and-setup.md.",
                    path.display()
                ),
                Err(why) => format!(
                    "{} could not be checked for an old marketplace source: {why}.",
                    path.display()
                ),
            };
            if !self.warnings.contains(&warning) {
                self.warnings.push(warning);
            }
        }
    }

    /// Verify the executable of the release directory that `install` names. The
    /// shared cache's own is verified already; another registry has a cache of
    /// its own.
    fn verify_executable(
        &mut self,
        context: &Context<'_>,
        registry: Registry<'_>,
        install: &Install,
        version: &str,
    ) {
        let cache = registry
            .0
            .map_or_else(|| context.cache_parent(), |config| config.join(LARCH_CACHE));
        let shown = install.shown(registry);
        let expected = real_directory(&cache.join(version));
        let root = install.root.as_deref().and_then(real_directory);
        let Some(root) = root.filter(|root| Some(root) == expected.as_ref()) else {
            self.warnings.push(format!(
                "larch {version} is not in the directory that the plugin list names for {shown}.{}",
                install.repair(registry, true)
            ));
            return;
        };
        let shared = real_directory(&context.cache_parent().join(version));
        if Some(&root) == shared.as_ref() || self.verified.contains(&root) {
            return;
        }
        if !context.bootstrap_installed_root(&root, version) {
            let quoted = shell_quote(&root.to_string_lossy());
            let repair = if root.join("scripts/larch.sh").is_file() {
                format!(
                    " Repair, with an absolute directory for <data>: CLAUDE_PLUGIN_ROOT={quoted} CLAUDE_PLUGIN_DATA=<data> {quoted}/scripts/larch.sh --version"
                )
            } else {
                format!(
                    " Its files are incomplete. Move that directory away first.{}",
                    install.repair(registry, true)
                )
            };
            self.warnings.push(format!(
                "the larch executable in {} could not be verified.{repair}",
                root.display()
            ));
        }
        self.verified.push(root);
    }
}

/// Whether the marketplace of the registry is larch's own. The driver has made
/// sure of the shared one.
fn trust(context: &Context<'_>, registry: Registry<'_>) -> Result<(), Refusal> {
    if registry.0.is_none() || context.marketplace_matches(registry.0) {
        return Ok(());
    }
    Err(Refusal {
        why: format!(
            "its marketplace larch-local is not {MARKETPLACE_SOURCE}, which has to be set first with {} plugin marketplace add {MARKETPLACE_SOURCE}",
            registry.claude()
        ),
        again: true,
    })
}

/// Prove the release, and have the registry's marketplace offer it.
fn prepare(
    context: &Context<'_>,
    registry: Registry<'_>,
    target: &mut Target<'_>,
) -> Result<(), Refusal> {
    let again = |why| Refusal { why, again: true };
    target.prove(context).map_err(again)?;
    if registry.0.is_none() && target.unproven.is_none() {
        return Ok(());
    }
    let refresh = ["plugin", "marketplace", "update", "larch-local"];
    succeed(context, &refresh, &context.cwd, registry).map_err(again)
}

/// The repair of each larch install that is for the home directory as a
/// project (#10229). An error says what can't be looked at.
///
/// It looks in the shared registry, in those of the accounts and in that of the
/// `session`.
#[must_use]
pub fn home_install_repairs(home: &Path, session: Option<PathBuf>) -> Vec<Result<String, String>> {
    let shared = home.join(".claude");
    let (configs, faults) = other_registries(home, session);
    let mut repairs = registry_repairs(home, &shared, Registry(None));
    for config in &configs {
        repairs.extend(registry_repairs(home, config, Registry(Some(config))));
    }
    repairs.extend(faults.into_iter().map(Err));
    repairs
}

/// [`home_install_repairs`] for one `registry`, whose file is under `config`.
fn registry_repairs(
    home: &Path,
    config: &Path,
    registry: Registry<'_>,
) -> Vec<Result<String, String>> {
    let path = config.join(REGISTRY);
    let unreadable = |why: &dyn std::fmt::Display| Err(format!("{}: {why}", path.display()));
    let text = match read_regular(&path, REGISTRY_BYTES) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Vec::new(),
        Err(error) => return vec![unreadable(&error)],
    };
    let mut document: Value = match serde_json::from_slice(&text) {
        Ok(document) => document,
        Err(error) => return vec![unreadable(&error)],
    };
    let rows = document
        .get_mut("plugins")
        .and_then(|plugins| plugins.get_mut(LARCH_ID));
    let rows = match rows.map(Value::take) {
        None => return Vec::new(),
        Some(Value::Array(rows)) => rows,
        Some(_) => return vec![unreadable(&"larch's installs are not a list")],
    };
    let listed = parse_rows(rows);
    let named = listed.installs.iter().filter(|row| row.is_for_home(home));
    named
        .map(|row| Ok(registry.home_repair(row.scope.as_deref().unwrap_or_default())))
        .chain(listed.faults.iter().map(|fault| unreadable(fault)))
        .collect()
}

fn file_identity(path: &Path) -> Option<(u64, u64)> {
    let file = fs::metadata(path).ok()?;
    Some((file.dev(), file.ino()))
}

/// Whether a project's settings name larch's marketplace by another source.
fn names_old_marketplace(settings: &Path) -> Result<bool, String> {
    let text = match read_regular(settings, SETTINGS_BYTES) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.to_string()),
    };
    let settings: Value = serde_json::from_slice(&text).map_err(|error| error.to_string())?;
    let source = &settings["extraKnownMarketplaces"]["larch-local"]["source"];
    Ok(!source.is_null() && source["url"].as_str() != Some(MARKETPLACE_SOURCE))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_install_for_the_home_directory_itself_is_named() {
        let root = tempfile::tempdir().expect("root");
        let (home, linked) = (root.path().join("home"), root.path().join("linked"));
        let own = home.join("own");
        std::os::unix::fs::symlink(&home, &linked).expect("link");
        for config in [&home.join(".claude"), &own] {
            fs::create_dir_all(config.join("plugins")).expect("plugins");
        }
        let entry = |config: &Path, rows: &[(&str, &Path)]| {
            let rows: Vec<_> = rows
                .iter()
                .map(|(scope, directory)| serde_json::json!({"scope": scope, "projectPath": directory}))
                .collect();
            let registry = serde_json::json!({"plugins": {LARCH_ID: rows}});
            fs::write(config.join(REGISTRY), registry.to_string()).expect("registry");
        };
        let shared = home.join(".claude");
        assert_eq!(home_install_repairs(&home, None), Vec::new());
        let gone = root.path().join("gone");
        entry(
            &shared,
            &[("project", &shared), ("local", &gone), ("user", &home)],
        );
        assert_eq!(home_install_repairs(&home, None), Vec::new());
        for (recorded, home) in [(&home, &home), (&linked, &home), (&home, &linked)] {
            entry(&shared, &[("project", recorded), ("local", recorded)]);
            let expected = ["project", "local"].map(|scope| Ok(Registry(None).home_repair(scope)));
            assert_eq!(home_install_repairs(home, None), expected);
        }
        // Another account's registry is named in the repair of its install.
        entry(&shared, &[]);
        entry(&own, &[("project", &home)]);
        fs::create_dir_all(home.join(".config/larch")).expect("directory");
        fs::write(
            home.join(".config/larch/larch.toml"),
            "[accounts.own]\nclaude = \"~/own\"\n",
        )
        .expect("accounts");
        let repairs = home_install_repairs(&home, None);
        let selected = format!("CLAUDE_CONFIG_DIR={}", shell_quote(&own.to_string_lossy()));
        assert!(
            matches!(&repairs[..], [Ok(repair)] if repair.contains(&selected)),
            "{repairs:?}"
        );
        // What can't be read hides nothing else, and nothing is waited for.
        entry(&shared, &[("project", &home)]);
        fs::write(own.join(REGISTRY), "[").expect("damaged");
        let session = root.path().join("session");
        fs::create_dir_all(session.join("plugins")).expect("plugins");
        nix::unistd::mkfifo(&session.join(REGISTRY), nix::sys::stat::Mode::S_IRWXU).expect("pipe");
        let repairs = home_install_repairs(&home, Some(session));
        assert!(
            matches!(&repairs[..], [Ok(_), Err(_), Err(_)]),
            "{repairs:?}"
        );
    }
}
