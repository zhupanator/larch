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
use crate::accounts::read_source;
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

/// What became of the other installs.
#[derive(Default)]
pub(super) struct Others {
    /// Whether one of them moved to another version.
    pub moved: bool,
    warnings: Vec<String>,
}

/// One larch install of a registry.
#[derive(Clone, Deserialize)]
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
    match other_registries(&context.home) {
        Ok(configs) => {
            for config in configs {
                others.upgrade_registry(context, Registry(Some(&config)), &mut target);
            }
        }
        Err(why) => others.warnings.push(format!(
            "the accounts' own plugin registries were not all checked for larch: {why}"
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
    let mut seen: Vec<_> = file_identity(&home.join(INSTALLED_REGISTRY_RELATIVE))
        .into_iter()
        .collect();
    let mut own = Vec::new();
    for config in configs {
        match fs::metadata(config.join(REGISTRY)) {
            Ok(registry) => {
                let registry = (registry.dev(), registry.ino());
                if !seen.contains(&registry) {
                    seen.push(registry);
                    own.push(config);
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(format!("{}: {error}", config.join(REGISTRY).display())),
        }
    }
    Ok(own)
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
    fn installs(self, context: &Context<'_>) -> Result<Vec<Install>, String> {
        let unreadable = |error: serde_json::Error| format!("the plugin list: {error}");
        let list: Vec<Value> =
            serde_json::from_slice(&context.plugin_list(self.0)?).map_err(unreadable)?;
        let mut installs = list
            .into_iter()
            .filter(|row| row.get("id").and_then(Value::as_str) == Some(LARCH_ID))
            .map(serde_json::from_value)
            .collect::<Result<Vec<Install>, _>>()
            .map_err(unreadable)?;
        if self.0.is_none() {
            let scoped = installs.iter().any(|install| install.scope.is_some());
            installs.retain(|install| scoped && install.scope.as_deref() != Some(USER_SCOPE));
        }
        Ok(installs)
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
        let account = registry.0.map_or_else(String::new, |config| {
            format!(", in the plugin registry of {}", config.display())
        });
        format!("{scope} scope{directory}{account}")
    }

    /// The command that updates it, where there is one.
    fn repair(&self, registry: Registry<'_>) -> String {
        let Ok((scope, directory)) = self.place(registry) else {
            return String::new();
        };
        let claude = registry.claude();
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
        let before = match registry.installs(context) {
            Ok(before) => before,
            Err(why) => {
                self.warnings.push(format!(
                    "the other larch installs{of} can't be read: {why}. Run /upgrade-larch again."
                ));
                return;
            }
        };
        if before.is_empty() {
            return;
        }
        let version = target.version;
        let is_old = |install: &Install| install.version.as_deref() != Some(version);
        let ready = if before.iter().any(is_old) {
            prepare(context, registry, target)
        } else {
            Ok(())
        };
        // What was tried with an old install, and why it failed.
        let tried: Vec<(&Install, Result<(), String>)> = before
            .iter()
            .filter(|install| is_old(install))
            .map(|install| {
                let updated = ready
                    .clone()
                    .and_then(|()| install.update(context, registry));
                (install, updated)
            })
            .collect();
        let updated = tried.iter().any(|(_, updated)| updated.is_ok());
        eprintln!("Other larch installs{of}:");
        let (after, unread) = match registry.installs(context) {
            Ok(after) => (after, None),
            Err(why) => (before.clone(), Some(why)),
        };
        for install in &after {
            let shown = install.shown(registry);
            let was = before.iter().find(|was| was.is_same(install));
            let tried = tried.iter().find(|(tried, _)| tried.is_same(install));
            let reason = tried.and_then(|(_, updated)| updated.clone().err());
            if let (Some(why), Some((_, Ok(())))) = (&unread, tried) {
                eprintln!("  {shown}: {} -> not known", install.at());
                self.warnings.push(format!(
                    "larch was updated for {shown}, but the list can't be read to prove it: {why}.{}",
                    install.repair(registry)
                ));
            } else {
                let gone = install
                    .project_path
                    .as_deref()
                    .is_some_and(|it| !it.is_dir());
                let gone = if gone {
                    " (its directory is not there)"
                } else {
                    ""
                };
                let was = was.map_or("none", Install::at);
                eprintln!("  {shown}: {was} -> {}{gone}", install.at());
                self.moved |= was != install.at();
                if is_old(install) {
                    let reason = reason.unwrap_or_else(|| "the update did not move it".to_owned());
                    self.warnings.push(format!(
                        "larch stays at {} for {shown}: {reason}.{}",
                        install.at(),
                        install.repair(registry)
                    ));
                }
            }
            self.check_directory(context, install, registry);
        }
        self.moved |= updated && unread.is_some();
        self.verify_executables(
            context,
            registry,
            &after,
            version,
            unread.is_some() && updated,
        );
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

    /// Verify the executable of each release directory that the installs at
    /// `version` name. The shared cache's own is verified already; another
    /// registry has a cache of its own. `unread` says that the list is from
    /// before the updates.
    fn verify_executables(
        &mut self,
        context: &Context<'_>,
        registry: Registry<'_>,
        installs: &[Install],
        version: &str,
        unread: bool,
    ) {
        let cache = registry
            .0
            .map_or_else(|| context.cache_parent(), |config| config.join(LARCH_CACHE));
        let expected = real_directory(&cache.join(version));
        let shared = real_directory(&context.cache_parent().join(version));
        let mut verified: Vec<PathBuf> = shared.into_iter().collect();
        let mut named: Vec<Option<PathBuf>> = installs
            .iter()
            .filter(|install| install.version.as_deref() == Some(version))
            .map(|install| install.root.clone())
            .collect();
        if unread {
            named.push(Some(cache.join(version)));
        }
        for path in named {
            let root = path.as_deref().and_then(real_directory);
            if root.is_none() || root != expected {
                let shown = path.unwrap_or_default();
                self.warnings.push(format!(
                    "an install of larch {version} names {:?} as its directory, which is not that release's in {}. Run /upgrade-larch again.",
                    shown.display().to_string(),
                    cache.display()
                ));
                continue;
            }
            let Some(root) = root.filter(|root| !verified.contains(root)) else {
                continue;
            };
            if !context.bootstrap_installed_root(&root, version) {
                let quoted = shell_quote(&root.to_string_lossy());
                self.warnings.push(format!(
                    "the larch executable in {} could not be verified. Repair, with an absolute directory for <data>: CLAUDE_PLUGIN_ROOT={quoted} CLAUDE_PLUGIN_DATA=<data> {quoted}/scripts/larch.sh --version",
                    root.display()
                ));
            }
            verified.push(root);
        }
    }
}

/// Prove the release, and have the registry's marketplace offer it.
fn prepare(
    context: &Context<'_>,
    registry: Registry<'_>,
    target: &mut Target<'_>,
) -> Result<(), String> {
    target.prove(context)?;
    if registry.0.is_none() && target.unproven.is_none() {
        return Ok(());
    }
    if !context.marketplace_matches(registry.0) {
        return Err(format!(
            "its marketplace larch-local is not {MARKETPLACE_SOURCE}, which has to be set first with {} plugin marketplace add {MARKETPLACE_SOURCE}",
            registry.claude()
        ));
    }
    let refresh = ["plugin", "marketplace", "update", "larch-local"];
    succeed(context, &refresh, &context.cwd, registry)
}

/// The repair of each larch install that is for the home directory as a
/// project, in the shared registry and in those of the accounts (#10229).
///
/// # Errors
///
/// Returns why a registry can't be read.
pub fn home_install_repairs(home: &Path) -> Result<Vec<String>, String> {
    let shared = home.join(".claude");
    let configs = other_registries(home)?;
    let others = configs
        .iter()
        .map(|config| (config, Registry(Some(config))));
    let mut repairs = Vec::new();
    for (config, registry) in std::iter::once((&shared, Registry(None))).chain(others) {
        let path = config.join(REGISTRY);
        let unreadable = |why: &dyn std::fmt::Display| format!("{}: {why}", path.display());
        let text = match fs::read(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(unreadable(&error)),
        };
        let mut document: Value =
            serde_json::from_slice(&text).map_err(|error| unreadable(&error))?;
        let rows = document
            .get_mut("plugins")
            .and_then(|plugins| plugins.get_mut(LARCH_ID));
        let Some(rows) = rows.map(Value::take) else {
            continue;
        };
        let rows: Vec<Install> =
            serde_json::from_value(rows).map_err(|error| unreadable(&error))?;
        repairs.extend(
            rows.iter()
                .filter(|row| row.is_for_home(home))
                .map(|row| registry.home_repair(row.scope.as_deref().unwrap_or_default())),
        );
    }
    Ok(repairs)
}

fn file_identity(path: &Path) -> Option<(u64, u64)> {
    let file = fs::metadata(path).ok()?;
    Some((file.dev(), file.ino()))
}

/// Whether a project's settings name larch's marketplace by another source.
fn names_old_marketplace(settings: &Path) -> Result<bool, String> {
    match fs::metadata(settings) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.to_string()),
        Ok(file) if !file.is_file() || file.len() > SETTINGS_BYTES => {
            return Err("it is not a file of an ordinary size".to_owned());
        }
        Ok(_) => {}
    }
    let text = fs::read(settings).map_err(|error| error.to_string())?;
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
        assert_eq!(home_install_repairs(&home), Ok(Vec::new()));
        let gone = root.path().join("gone");
        entry(
            &shared,
            &[("project", &shared), ("local", &gone), ("user", &home)],
        );
        assert_eq!(home_install_repairs(&home), Ok(Vec::new()));
        for (recorded, home) in [(&home, &home), (&linked, &home), (&home, &linked)] {
            entry(&shared, &[("project", recorded), ("local", recorded)]);
            let expected = ["project", "local"].map(|scope| Registry(None).home_repair(scope));
            assert_eq!(home_install_repairs(home), Ok(expected.to_vec()));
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
        let repairs = home_install_repairs(&home).expect("read");
        let selected = format!("CLAUDE_CONFIG_DIR={}", shell_quote(&own.to_string_lossy()));
        assert!(
            matches!(&repairs[..], [repair] if repair.contains(&selected)),
            "{repairs:?}"
        );
        fs::write(own.join(REGISTRY), "[").expect("damaged");
        home_install_repairs(&home).expect_err("damaged");
    }
}
