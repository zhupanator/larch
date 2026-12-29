//! The larch installs beside the default account's user-scope one: those of a
//! project or a local scope, and those in the registry of another account.
//!
//! They are moved once the user-scope result is final, so that its rollback
//! never meets their changes. What can't be moved ends in a warning and leaves
//! that result as it is.

use super::{
    Context, InstalledEntry, LARCH_ID, MARKETPLACE_SOURCE, USER_SCOPE, real_directory, relay,
};
use crate::accounts::read_source;
use larch_core::{
    account_vendors,
    accounts::{AccountRole, AccountsFault, CLAUDE_CONFIG_DIR_ENV, parse_accounts},
    shell_quote,
};
use serde_json::Value;
use std::{
    env, fs,
    os::unix::fs::MetadataExt as _,
    path::{Path, PathBuf},
};

const PLUGINS: &str = "plugins";
const REGISTRY: &str = "plugins/installed_plugins.json";
const LARCH_CACHE: &str = "plugins/cache/larch-local/larch";

/// What became of the other installs.
#[derive(Default)]
pub(super) struct Others {
    /// Whether one of them moved to another version.
    pub moved: bool,
    warnings: Vec<String>,
}

impl Others {
    /// Name last what the operator has to look at.
    pub(super) fn warn(&self) {
        for warning in &self.warnings {
            eprintln!("Warning: {warning}");
        }
    }
}

/// Bring every other install larch finds to `version`. `refreshed` says that
/// the shared marketplace was just updated.
pub(super) fn upgrade(context: &Context<'_>, version: &str, refreshed: bool) -> Others {
    let mut others = Others::default();
    others.upgrade_registry(context, None, version, refreshed);
    match other_registries(&context.home) {
        Ok(configs) => {
            for config in configs {
                others.upgrade_registry(context, Some(&config), version, false);
            }
        }
        Err(why) => others.warnings.push(format!(
            "the accounts' own plugin registries were not checked for larch: {why}"
        )),
    }
    others
}

/// The Claude configurations larch knows that have a plugin registry of their
/// own.
fn other_registries(home: &Path) -> Result<Vec<PathBuf>, String> {
    let mut configs: Vec<PathBuf> = env::var_os(CLAUDE_CONFIG_DIR_ENV)
        .map(PathBuf::from)
        .filter(|config| config.is_absolute())
        .into_iter()
        .collect();
    let vendors = account_vendors();
    if let Some(source) = read_source(home).map_err(|error| error.for_operator())? {
        let document = parse_accounts(&source, home, &vendors).map_err(|faults| {
            let faults: Vec<_> = faults.iter().map(AccountsFault::for_operator).collect();
            faults.join("; ")
        })?;
        for host in vendors.iter().filter(|it| it.role() == AccountRole::Host) {
            let homes = document.entries.iter();
            configs.extend(homes.filter_map(|entry| entry.homes.get(host.key()).cloned()));
        }
    }
    let mut seen: Vec<PathBuf> = fs::canonicalize(home.join(".claude").join(PLUGINS))
        .into_iter()
        .collect();
    configs.retain(|config| {
        config.join(REGISTRY).is_file()
            && fs::canonicalize(config.join(PLUGINS)).is_ok_and(|plugins| {
                let new = !seen.contains(&plugins);
                seen.push(plugins);
                new
            })
    });
    Ok(configs)
}

impl InstalledEntry {
    fn at(&self) -> &str {
        self.version.as_deref().unwrap_or("an unknown version")
    }

    fn is_same_install(&self, other: &Self) -> bool {
        self.scope == other.scope && self.project_path == other.project_path
    }

    /// The scope and the directory to update this install with.
    fn target<'a>(&'a self, config: Option<&'a Path>) -> Result<(&'a str, &'a Path), String> {
        match self.scope.as_deref() {
            Some(USER_SCOPE) => config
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

    fn shown(&self, config: Option<&Path>) -> String {
        let scope = self.scope.as_deref().unwrap_or("unknown");
        let directory = self
            .project_path
            .as_ref()
            .map_or_else(String::new, |path| format!(", {}", path.display()));
        let account = config.map_or_else(String::new, |config| {
            format!(", in the plugin registry of {}", config.display())
        });
        format!("{scope} scope{directory}{account}")
    }
}

impl Others {
    fn upgrade_registry(
        &mut self,
        context: &Context<'_>,
        config: Option<&Path>,
        version: &str,
        refreshed: bool,
    ) {
        let read = |warnings: &mut Vec<String>| {
            context
                .larch_entries(config)
                .map_err(|why| {
                    let of = config.map_or_else(String::new, |config| {
                        format!(" of {}", config.display())
                    });
                    warnings.push(format!(
                        "the other larch installs{of} can't be read: {why}. Run /upgrade-larch again."
                    ));
                })
                .ok()
        };
        let Some(mut installs) = read(&mut self.warnings) else {
            return;
        };
        if config.is_none() {
            let scoped = installs.iter().any(|install| install.scope.is_some());
            installs.retain(|install| scoped && install.scope.as_deref() != Some(USER_SCOPE));
        }
        if installs.is_empty() {
            return;
        }
        let is_old = |install: &InstalledEntry| install.version.as_deref() != Some(version);
        if !refreshed && installs.iter().any(is_old) {
            let arguments = ["plugin", "marketplace", "update", "larch-local"];
            // An update without it moves nothing, which is found below.
            if let Ok(output) = context.claude_in(&arguments, &context.cwd, config) {
                relay(&output);
            }
        }
        // Why an install was not updated, where that is known.
        let mut reasons = Vec::new();
        for install in &installs {
            reasons.push(if is_old(install) {
                update(context, install, config).err()
            } else {
                None
            });
        }
        let Some(after) = read(&mut self.warnings) else {
            return;
        };
        eprintln!("Other larch installs:");
        for (install, reason) in installs.iter().zip(reasons) {
            let shown = install.shown(config);
            let now = after.iter().find(|now| now.is_same_install(install));
            let at = now.map_or("gone", InstalledEntry::at);
            eprintln!("  {shown}: {} -> {at}", install.at());
            self.moved |= at != install.at();
            if now.is_none_or(is_old) {
                let reason = reason.unwrap_or_else(|| "the update did not move it".to_owned());
                let repair = repair(install, config);
                self.warnings.push(format!(
                    "larch stays at {at} for {shown}: {reason}.{repair}"
                ));
            }
            self.check_directory(context, install, config);
        }
        if let Some(config) = config {
            self.verify_executable(context, config, &after, version);
        }
    }

    /// Report what larch leaves to the operator in a project's directory.
    fn check_directory(
        &mut self,
        context: &Context<'_>,
        install: &InstalledEntry,
        config: Option<&Path>,
    ) {
        let Some(directory) = install.project_path.as_deref() else {
            return;
        };
        if is_same_directory(directory, &context.home) {
            if config.is_none()
                && let Some(scope @ ("project" | "local")) = install.scope.as_deref()
            {
                self.warnings.push(format!(
                    "larch is installed a second time, for your home directory as a project. A session of another account in that directory causes this. Repair: {}",
                    home_repair(scope)
                ));
            }
            return;
        }
        for name in ["settings.json", "settings.local.json"] {
            let path = directory.join(".claude").join(name);
            if names_old_marketplace(&path) {
                self.warnings.push(format!(
                    "{} names another source for the marketplace larch-local than {MARKETPLACE_SOURCE}. larch doesn't edit a project's settings; see Upgrade in docs/installation-and-setup.md.",
                    path.display()
                ));
            }
        }
    }

    /// A registry of its own has a cache of its own, whose new release needs
    /// its executable before a session starts with it.
    fn verify_executable(
        &mut self,
        context: &Context<'_>,
        config: &Path,
        installs: &[InstalledEntry],
        version: &str,
    ) {
        let root = config.join(LARCH_CACHE).join(version);
        let is_there = |install: &InstalledEntry| {
            let path = install.install_path.as_deref();
            install.version.as_deref() == Some(version)
                && path.is_some_and(|path| is_same_directory(path, &root))
        };
        if installs.iter().any(is_there)
            && !real_directory(&root)
                .is_some_and(|root| context.bootstrap_installed_root(&root, version))
        {
            let quoted = shell_quote(&root.to_string_lossy());
            self.warnings.push(format!(
                "the larch executable in {} could not be verified. Repair, with an absolute directory for <data>: CLAUDE_PLUGIN_ROOT={quoted} CLAUDE_PLUGIN_DATA=<data> {quoted}/scripts/larch.sh --version",
                root.display()
            ));
        }
    }
}

fn update(
    context: &Context<'_>,
    install: &InstalledEntry,
    config: Option<&Path>,
) -> Result<(), String> {
    let (scope, directory) = install.target(config)?;
    if !directory.is_dir() {
        return Err("its directory is not there, and larch doesn't create it".to_owned());
    }
    let arguments = ["plugin", "update", LARCH_ID, "--scope", scope];
    let output = context
        .claude_in(&arguments, directory, config)
        .map_err(|failure| failure.message)?;
    relay(&output);
    if output.status().success() {
        Ok(())
    } else {
        Err("claude plugin update failed".to_owned())
    }
}

/// The command that updates `install`, where there is one.
fn repair(install: &InstalledEntry, config: Option<&Path>) -> String {
    let Ok((scope, directory)) = install.target(config) else {
        return String::new();
    };
    let claude = config.map_or_else(
        || format!("env -u {CLAUDE_CONFIG_DIR_ENV} claude"),
        |config| {
            let config = shell_quote(&config.to_string_lossy());
            format!("{CLAUDE_CONFIG_DIR_ENV}={config} claude")
        },
    );
    let when = if directory.is_dir() {
        "Repair"
    } else {
        "Once the directory is back"
    };
    format!(
        " {when}: cd {} && {claude} plugin marketplace update larch-local && {claude} plugin update {LARCH_ID} --scope {scope}",
        shell_quote(&directory.to_string_lossy())
    )
}

fn home_repair(scope: &str) -> String {
    format!(
        "cd ~ && claude plugin uninstall {LARCH_ID} --scope {scope} && env -u {CLAUDE_CONFIG_DIR_ENV} claude plugin enable {LARCH_ID} --scope {USER_SCOPE}"
    )
}

/// The repair for a larch entry of the shared registry whose project is the
/// home directory, when there is one (#10229).
#[must_use]
pub fn home_entry_repair(home: &Path) -> Option<String> {
    let registry = fs::read(home.join(super::INSTALLED_REGISTRY_RELATIVE)).ok()?;
    let registry: Value = serde_json::from_slice(&registry).ok()?;
    let rows = registry.get("plugins")?.get(LARCH_ID)?.as_array()?;
    rows.iter().find_map(|row| {
        let scope = row.get("scope")?.as_str()?;
        let directory = Path::new(row.get("projectPath")?.as_str()?);
        (matches!(scope, "project" | "local") && is_same_directory(directory, home))
            .then(|| home_repair(scope))
    })
}

fn is_same_directory(one: &Path, other: &Path) -> bool {
    let file = |path: &Path| fs::metadata(path).ok().map(|file| (file.dev(), file.ino()));
    one.is_absolute() && file(one).is_some_and(|one| file(other) == Some(one))
}

fn names_old_marketplace(settings: &Path) -> bool {
    let read = fs::read(settings).ok();
    read.and_then(|text| serde_json::from_slice::<Value>(&text).ok())
        .and_then(|settings| {
            let marketplaces = settings.get("extraKnownMarketplaces")?;
            let source = marketplaces.get("larch-local")?.get("source")?;
            Some(source.get("url").and_then(Value::as_str) != Some(MARKETPLACE_SOURCE))
        })
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_entry_for_the_home_directory_itself_is_named() {
        let root = tempfile::tempdir().expect("root");
        let (home, linked) = (root.path().join("home"), root.path().join("linked"));
        let registry = home.join(super::super::INSTALLED_REGISTRY_RELATIVE);
        fs::create_dir_all(registry.parent().expect("plugins")).expect("plugins");
        std::os::unix::fs::symlink(&home, &linked).expect("link");
        assert_eq!(home_entry_repair(&home), None);
        let entry = |scope: &str, directory: &Path| {
            let row = serde_json::json!({"scope": scope, "projectPath": directory});
            let registry_text =
                serde_json::json!({"plugins": {LARCH_ID: [{"scope": "user"}, row]}});
            fs::write(&registry, registry_text.to_string()).expect("registry");
        };
        for directory in [home.join(".claude"), root.path().join("gone")] {
            entry("project", &directory);
            assert_eq!(home_entry_repair(&home), None);
        }
        for (recorded, home) in [(&home, &home), (&linked, &home), (&home, &linked)] {
            entry("project", recorded);
            assert_eq!(home_entry_repair(home), Some(home_repair("project")));
        }
    }
}
