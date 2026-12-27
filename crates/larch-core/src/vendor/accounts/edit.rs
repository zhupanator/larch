//! Changing one account entry of the operator's `larch.toml`.
//!
//! Every change keeps the rest of the file as the operator wrote it, and is
//! refused when what the file says besides that entry would change.

use super::{AccountRole, AccountVendor};
use std::{collections::BTreeMap, error::Error, fmt, path::Path};
use toml_edit::{DocumentMut, InlineTable, Item, Table, TableLike, Value};

const ACCOUNTS: &str = "accounts";
const HOME: &str = "home";

/// Why the file was not changed. Its text quotes nothing of the file.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EditFault {
    /// The file can't be read as TOML.
    Unreadable,
    /// `accounts`, or the entry in it, is not a table.
    NotATable,
    /// The change would also change another setting.
    Unrelated,
}

impl fmt::Display for EditFault {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Unreadable => "larch.toml is not valid TOML",
            Self::NotATable => "larch.toml has an account that is not a table",
            Self::Unrelated => "the change would also change another setting of larch.toml",
        })
    }
}

impl Error for EditFault {}

/// `path` as the file spells it: under the operator's home by `~/`.
#[must_use]
pub fn spelled(path: &Path, user_home: &Path) -> String {
    path.strip_prefix(user_home)
        .ok()
        .filter(|rest| !rest.as_os_str().is_empty())
        .map_or_else(
            || path.to_string_lossy().into_owned(),
            |rest| format!("~/{}", rest.to_string_lossy()),
        )
}

/// Give the entry `label` the `homes`, by vendor key and as [`spelled`]. A
/// vendor of the entry that `homes` leaves out stays as it is.
///
/// # Errors
///
/// Returns why the file must stay as it is.
pub fn with_entry(
    source: &str,
    label: &str,
    homes: &BTreeMap<&'static str, String>,
    vendors: &[&'static dyn AccountVendor],
) -> Result<String, EditFault> {
    let mut document = parse(source)?;
    let accounts = document.entry(ACCOUNTS).or_insert_with(|| {
        let mut table = Table::new();
        table.set_implicit(true);
        Item::Table(table)
    });
    let accounts = accounts.as_table_like_mut().ok_or(EditFault::NotATable)?;
    if !accounts.contains_key(label) {
        accounts.insert(label, Item::Table(Table::new()));
    }
    let entry = accounts
        .get_mut(label)
        .and_then(Item::as_table_like_mut)
        .ok_or(EditFault::NotATable)?;
    for vendor in vendors {
        let Some(home) = homes.get(vendor.key()) else {
            continue;
        };
        if vendor.role() == AccountRole::Host {
            replace(entry, vendor.key(), home);
        } else if let Some(fields) = entry.get_mut(vendor.key()) {
            let fields = fields.as_table_like_mut().ok_or(EditFault::NotATable)?;
            replace(fields, HOME, home);
        } else {
            let mut fields = InlineTable::new();
            fields.insert(HOME, Value::from(home.as_str()));
            entry.insert(vendor.key(), Item::Value(Value::InlineTable(fields)));
        }
    }
    checked(source, document.to_string(), label)
}

/// Take the entry `label` out, and the `accounts` table with its last one.
///
/// # Errors
///
/// Returns why the file must stay as it is.
pub fn without_entry(source: &str, label: &str) -> Result<String, EditFault> {
    let mut document = parse(source)?;
    let Some(accounts) = document.get_mut(ACCOUNTS) else {
        return Ok(source.to_owned());
    };
    let accounts = accounts.as_table_like_mut().ok_or(EditFault::NotATable)?;
    accounts.remove(label);
    if accounts.is_empty() {
        document.remove(ACCOUNTS);
    }
    checked(source, document.to_string(), label)
}

/// Set a value and keep the comment beside it.
fn replace(table: &mut dyn TableLike, key: &str, text: &str) {
    let mut value = Value::from(text);
    if let Some(earlier) = table.get(key).and_then(Item::as_value) {
        *value.decor_mut() = earlier.decor().clone();
    }
    table.insert(key, Item::Value(value));
}

fn parse(source: &str) -> Result<DocumentMut, EditFault> {
    source.parse().map_err(|_| EditFault::Unreadable)
}

/// `edited`, when it says the same as `source` of all but the entry `label`.
fn checked(source: &str, edited: String, label: &str) -> Result<String, EditFault> {
    let rest = |text: &str| -> Result<toml::Table, EditFault> {
        let mut table: toml::Table = text.parse().map_err(|_| EditFault::Unreadable)?;
        let empty = table
            .get_mut(ACCOUNTS)
            .and_then(toml::Value::as_table_mut)
            .is_some_and(|accounts| {
                accounts.remove(label);
                accounts.is_empty()
            });
        if empty {
            table.remove(ACCOUNTS);
        }
        Ok(table)
    };
    if rest(source)? == rest(&edited)? {
        Ok(edited)
    } else {
        Err(EditFault::Unrelated)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{account_vendors, accounts::parse_accounts};

    const FILE: &str = "# mine\n[models]\nx = 1 # keep\n\n[accounts.home]\nclaude = \"~/.claude\" # first\ncodex = { home = \"~/.codex\" }\n\n# prices\n[prices]\ny = 2\n";

    fn homes(pairs: &[(&'static str, &str)]) -> BTreeMap<&'static str, String> {
        pairs
            .iter()
            .map(|(key, home)| (*key, (*home).to_owned()))
            .collect()
    }

    #[test]
    fn adds_and_removes_an_entry_and_keeps_the_rest() {
        let vendors = &account_vendors();
        let given = homes(&[("claude", "~/work"), ("cursor", "~/work-cursor")]);
        let added = with_entry(FILE, "work", &given, vendors).expect("added");
        for kept in ["# mine", "x = 1 # keep", "# first", "# prices", "y = 2"] {
            assert!(added.contains(kept), "{kept}: {added}");
        }
        let read = parse_accounts(&added, Path::new("/u"), vendors).expect("valid");
        let work = read
            .entries
            .iter()
            .find(|entry| entry.label == "work")
            .expect("entry");
        assert_eq!(work.homes["cursor"], Path::new("/u/work-cursor"));
        assert_eq!(without_entry(&added, "work").as_deref(), Ok(FILE));
    }

    #[test]
    fn changes_one_home_in_place() {
        let given = homes(&[("claude", "~/new"), ("codex", "~/other")]);
        let changed = with_entry(FILE, "home", &given, &account_vendors()).expect("changed");
        assert!(changed.contains("claude = \"~/new\" # first"), "{changed}");
        assert!(
            changed.contains("codex = { home = \"~/other\" }"),
            "{changed}"
        );
    }

    #[test]
    fn the_first_entry_makes_the_table_and_the_last_takes_it() {
        let given = homes(&[("claude", "~/.claude")]);
        let made = with_entry("", "private", &given, &account_vendors()).expect("made");
        assert_eq!(made, "[accounts.private]\nclaude = \"~/.claude\"\n");
        assert_eq!(without_entry(&made, "private").as_deref(), Ok(""));
        assert_eq!(
            with_entry("accounts = 1", "a", &given, &account_vendors()),
            Err(EditFault::NotATable)
        );
        assert_eq!(without_entry("[", "a"), Err(EditFault::Unreadable));
    }

    #[test]
    fn spells_a_path_under_the_home() {
        assert_eq!(spelled(Path::new("/u/x y"), Path::new("/u")), "~/x y");
        assert_eq!(spelled(Path::new("/u"), Path::new("/u")), "/u");
        assert_eq!(spelled(Path::new("/ux"), Path::new("/u")), "/ux");
    }
}
