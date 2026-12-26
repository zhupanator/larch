//! The files an account setup writes: the operator's `larch.toml`, a new
//! Claude configuration's settings, and the launchers.
//!
//! A launcher is larch's own while it is byte for byte what larch wrote, which
//! a private record of digests says. Any other file is left as it is.

use crate::{
    TemporaryRoot,
    accounts::{ACCOUNTS_FILE, read_source},
    atomic_write_utf8_in,
};
use larch_core::{
    accounts::{AccountVendor, LARCH_ACCOUNT_ENV, LARCH_ACCOUNTS_DOCUMENT_ENV, edit::EditFault},
    hex_lower,
};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
};

/// Where the launchers are, under the operator's home.
pub const LAUNCHER_DIRECTORY: &str = ".local/bin";
/// The terminal's way into the account commands.
pub const ACCOUNTS_LAUNCHER: &str = "larch-accounts";
const LARCH_PLUGIN: &str = "larch@larch-local";
const PLUGINS: &str = ".claude/plugins";
const RECORD: &str = "account-launchers.json";

fn failed(what: &str, error: &dyn std::fmt::Display) -> String {
    format!("{what} can't be written: {error}")
}

/// Make `directory` and what is missing above it, for the operator alone.
pub(crate) fn private_directories(directory: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt as _;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(directory)
}

pub(crate) fn write_private(path: &Path, text: &str, mode: u32) -> Result<(), String> {
    let name = path.file_name().unwrap_or_default();
    let shown = name.to_string_lossy();
    let directory = path.parent().unwrap_or(path);
    private_directories(directory).map_err(|error| failed(&shown, &error.kind()))?;
    let root = TemporaryRoot::resolve(Some(directory)).map_err(|error| failed(&shown, &error))?;
    atomic_write_utf8_in(&root, &root.path().join(name), text, true, mode)
        .map_err(|error| failed(&shown, &error))
}

/// Change the operator's file by `edit`, when it still is `document`.
pub(crate) fn edit_document(
    user_home: &Path,
    document: &str,
    edit: impl FnOnce(&str) -> Result<String, EditFault>,
) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt as _;
    let read = || read_source(user_home).map_err(|error| error.for_operator());
    let unchanged = |source: &Option<String>| {
        if identity(source.as_deref()) == document {
            Ok(())
        } else {
            Err(format!("~/{ACCOUNTS_FILE} was changed; try again"))
        }
    };
    let source = read()?;
    unchanged(&source)?;
    let text = source.as_deref().unwrap_or_default();
    let edited = edit(text).map_err(|error| error.to_string())?;
    if edited == text {
        return Ok(());
    }
    let path = user_home.join(ACCOUNTS_FILE);
    let mode = fs::metadata(&path).map_or(0o600, |file| file.permissions().mode() & 0o777);
    unchanged(&read()?)?;
    write_private(&path, &edited, mode)
}

/// What names a version of the operator's file; empty where there is none.
pub(crate) fn identity(source: Option<&str>) -> String {
    source.map_or_else(String::new, |source| hex_lower(&Sha256::digest(source)))
}

/// Enable the installed larch in a Claude configuration, and change nothing
/// else in it. Returns what the operator should know.
pub(crate) fn enable_larch(home: &Path) -> Result<Option<String>, String> {
    use std::os::unix::fs::PermissionsExt as _;
    let path = home.join("settings.json");
    let (mut settings, mode) = match fs::symlink_metadata(&path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => (json!({}), 0o600),
        Err(error) => return Err(failed("settings.json", &error.kind())),
        Ok(metadata) => {
            let settings = fs::read_to_string(&path)
                .ok()
                .and_then(|text| serde_json::from_str::<Value>(&text).ok());
            let enabled = settings
                .as_ref()
                .and_then(|settings| settings.get("enabledPlugins")?.get(LARCH_PLUGIN));
            if enabled == Some(&Value::Bool(true)) {
                return Ok(None);
            }
            match settings {
                Some(settings)
                    if metadata.is_file()
                        && enabled.is_none()
                        && settings.is_object()
                        && settings.get("enabledPlugins").is_none_or(Value::is_object) =>
                {
                    (settings, metadata.permissions().mode() & 0o777)
                }
                _ => {
                    return Ok(Some(
                        "larch is not enabled in this Claude configuration, whose own settings larch leaves alone; enable it there with /plugin".to_owned(),
                    ));
                }
            }
        }
    };
    settings["enabledPlugins"][LARCH_PLUGIN] = Value::Bool(true);
    let text = serde_json::to_string_pretty(&settings).map_err(|e| failed("settings.json", &e))?;
    write_private(&path, &format!("{text}\n"), mode).map(|()| None)
}

fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// Variables that would give a session another login than its account's.
fn unset(vendors: &[&'static dyn AccountVendor]) -> String {
    let mut names: Vec<&str> = vendors
        .iter()
        .flat_map(|vendor| {
            let names = vendor.excluded_environment().iter().copied();
            names.chain(vendor.home_variable())
        })
        .chain([LARCH_ACCOUNT_ENV, LARCH_ACCOUNTS_DOCUMENT_ENV])
        .collect();
    names.sort_unstable();
    names.dedup();
    format!("unset {}\n", names.join(" "))
}

/// The name of the launcher of `label`, for the vendor larch runs under.
#[must_use]
pub fn launcher_name(host: &dyn AccountVendor, label: &str) -> String {
    format!("{}-{label}", host.key())
}

/// The launcher that starts `host` under `home`.
#[must_use]
pub fn account_launcher(
    vendors: &[&'static dyn AccountVendor],
    host: &dyn AccountVendor,
    home: &Path,
    user_home: &Path,
) -> String {
    // The host reads its default directory differently when it is named.
    let selected = host
        .home_variable()
        .filter(|_| home != host.default_home(user_home))
        .map_or_else(String::new, |name| {
            format!("export {name}={}\n", quoted(&home.to_string_lossy()))
        });
    format!(
        "#!/bin/sh\n# Written by larch. Change accounts with {ACCOUNTS_LAUNCHER}.\n{}{selected}export CLAUDE_CODE_PLUGIN_CACHE_DIR=\"$HOME/{PLUGINS}\"\nexec {} \"$@\"\n",
        unset(vendors),
        host.executables()[0]
    )
}

/// The launcher of the account commands. It names no release: it asks the
/// installation which one is there.
#[must_use]
pub fn accounts_launcher(vendors: &[&'static dyn AccountVendor]) -> String {
    format!(
        r#"#!/bin/sh
# Written by larch. Runs the account commands of the installed larch.
set -eu
{unset}unset CLAUDECODE
export CLAUDE_CODE_PLUGIN_CACHE_DIR="$HOME/{PLUGINS}"
root=$(claude plugin list --json | jq -r '[.[] | select(.id == "{LARCH_PLUGIN}" and .scope == "user") | .installPath] | if length == 1 then .[0] else empty end')
case "$root" in
  *..* | '') root= ;;
  "$HOME/{PLUGINS}/cache/"*) ;;
  *) root= ;;
esac
if [ -z "$root" ] || [ ! -x "$root/scripts/larch.sh" ]; then
  echo "{ACCOUNTS_LAUNCHER}: larch is not installed for this user; install it as docs/installation-and-setup.md says" >&2
  exit 1
fi
export CLAUDE_PLUGIN_ROOT="$root"
export CLAUDE_PLUGIN_DATA="$HOME/{PLUGINS}/data/larch-larch-local"
exec "$root/scripts/larch.sh" accounts wizard "$@"
"#,
        unset = unset(vendors),
    )
}

/// The launchers larch wrote, by a record beside its account evidence.
pub(crate) struct Launchers<'a> {
    pub state: &'a Path,
    pub user_home: &'a Path,
}

impl Launchers<'_> {
    fn path(&self, name: &str) -> PathBuf {
        self.user_home.join(LAUNCHER_DIRECTORY).join(name)
    }

    fn record(&self) -> Result<BTreeMap<String, String>, String> {
        match fs::read_to_string(self.state.join(RECORD)) {
            Ok(text) => serde_json::from_str(&text)
                .map_err(|_| "larch's record of its launchers is damaged".to_owned()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(BTreeMap::new()),
            Err(error) => Err(format!("larch's record of its launchers: {}", error.kind())),
        }
    }

    fn keep(&self, record: &BTreeMap<String, String>) -> Result<(), String> {
        let text = serde_json::to_string(record).map_err(|error| failed(RECORD, &error))?;
        write_private(&self.state.join(RECORD), &text, 0o600)
    }

    /// The text of a launcher, `None` where there is none.
    fn found(&self, name: &str) -> Result<Option<String>, ()> {
        match fs::symlink_metadata(self.path(name)) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Ok(metadata) if metadata.is_file() => {
                fs::read_to_string(self.path(name)).map(Some).map_err(drop)
            }
            Ok(_) | Err(_) => Err(()),
        }
    }

    /// Write the launcher `name`, unless a file there isn't larch's own.
    pub(crate) fn write(&self, name: &str, text: &str) -> Result<Option<String>, String> {
        let mut record = self.record()?;
        let own = match self.found(name) {
            Ok(None) => true,
            Ok(Some(found)) => found == text || record.get(name) == Some(&identity(Some(&found))),
            Err(()) => false,
        };
        if !own {
            return Ok(Some(format!(
                "~/{LAUNCHER_DIRECTORY}/{name} is there and not as larch wrote it, so it was left alone"
            )));
        }
        write_private(&self.path(name), text, 0o755)?;
        record.insert(name.to_owned(), identity(Some(text)));
        self.keep(&record)?;
        Ok(None)
    }

    /// Delete the launcher `name`, unless it was changed.
    pub(crate) fn remove(&self, name: &str) -> Result<Option<String>, String> {
        let mut record = self.record()?;
        let wrote = record.remove(name);
        let mut note = None;
        match self.found(name) {
            Ok(None) => {}
            Ok(Some(found)) if wrote == Some(identity(Some(&found))) => {
                fs::remove_file(self.path(name)).map_err(|error| failed(name, &error.kind()))?;
            }
            Ok(Some(_)) | Err(()) => {
                note = Some(format!(
                    "~/{LAUNCHER_DIRECTORY}/{name} is not as larch wrote it, so it was left alone"
                ));
            }
        }
        self.keep(&record)?;
        Ok(note)
    }
}
