//! The account procedure of [`larch_core::accounts::setup`] on this machine.
//!
//! It looks at the logins that are there, keeps the operation in a
//! private file between commands, signs in, and changes the files.
//!
//! The skill and the terminal both call it and show what it returns. What it
//! returns names an identity only in the question that asks about it.

use crate::{
    PathIntent, TemporaryRoot,
    account_files::{
        ACCOUNTS_LAUNCHER, LAUNCHER_DIRECTORY, Launchers, account_launcher, accounts_launcher,
        edit_document, enable_larch, identity, launcher_name, private_directories, write_private,
    },
    account_health::{AccountReport, Identities, change_evidence, evidence_path, read_evidence},
    account_leftovers::LoginRecord,
    account_login::{LOGIN_TIMEOUT, LoginRequest, OperatorPort, inspect, sign_in, uses_store},
    accounts::{check_home, check_private, directory_identity, find_on_path, read_source},
    filesystem::{PrivateFileLock, lock_private_file, try_lock_private_file},
};
use larch_core::{
    ProcessCancellation,
    accounts::{
        AccountEntry, AccountHealth, AccountIdentity, AccountReading, AccountRole, AccountRoute,
        AccountVendor, AccountsFault,
        edit::{spelled, with_entry, without_entry},
        judge, parse_accounts,
        setup::{
            Answers, DIRECTORY, Found, Ground, Interface, Login, LoginState, Next, OFFERED_LABELS,
            Purpose, SETUP_SCHEMA, Setup, SetupFault, Stage,
        },
    },
};
use serde::Serialize;
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

const OPERATION: &str = "account-setup.json";
/// Held by the one login under way.
const LOGIN_LOCK: &str = "account-login.lock";
const ELSEWHERE: &str = "go on in a terminal: run larch-accounts";

/// What an operator starts or goes on with.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Begin {
    /// The operation under way; else a first setup or the repairs needed.
    Continue,
    /// Choose accounts, with more directories to look for sign-ins in, each
    /// by its vendor's key.
    Setup(Vec<(String, PathBuf)>),
    Repair {
        label: String,
        vendor: String,
    },
    Replace {
        label: String,
        vendor: String,
    },
    Remove {
        label: String,
    },
    Cancel,
}

/// One configured login, without its identity.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct AccountState {
    pub label: String,
    pub vendor: &'static str,
    pub name: &'static str,
    pub state: &'static str,
    pub usable: bool,
    /// Whether signing in again would repair it.
    pub repair: bool,
    pub detail: String,
}

/// What a command returns to the skill or the terminal.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct SetupReport {
    pub schema: u32,
    /// The operation and its revision, which an answer must name.
    pub operation: Option<String>,
    pub revision: Option<String>,
    pub next: Next,
    pub notes: Vec<String>,
    pub accounts: Vec<AccountState>,
}

/// The accounts of one operator on this machine.
#[derive(Clone, Copy)]
pub struct SetupEngine<'a> {
    pub vendors: &'a [&'static dyn AccountVendor],
    pub user_home: &'a Path,
    pub variable: &'a (dyn Fn(&str) -> Option<OsString> + Sync),
    pub interface: Interface,
    /// Why the login of a label must stay as it is, when work needs it.
    pub in_use: &'a (dyn Fn(&str) -> Result<Option<String>, String> + Sync),
}

/// The operator's file as one command reads it.
struct Document {
    entries: Vec<AccountEntry>,
    identity: String,
}

impl Document {
    fn home(&self, label: &str, vendor: &str) -> Option<&PathBuf> {
        let entry = self.entries.iter().find(|entry| entry.label == label)?;
        entry.homes.get(vendor)
    }
}

fn evidence_of(reading: &AccountReading) -> Option<String> {
    (reading.signed_in == Some(true) && reading.route == AccountRoute::Login)
        .then(|| reading.identity.as_ref().map(AccountIdentity::evidence))
        .flatten()
}

fn kept<'a>(identities: &'a Identities, label: &str, vendor: &str) -> Option<&'a str> {
    identities.get(label)?.get(vendor).map(String::as_str)
}

fn another(identities: &Identities, label: &str, vendor: &str, seen: &str) -> Option<String> {
    identities
        .iter()
        .find(|(other, vendors)| {
            *other != label && vendors.get(vendor).is_some_and(|evidence| evidence == seen)
        })
        .map(|(other, _)| other.clone())
}

impl SetupEngine<'_> {
    fn state(&self) -> Result<PathBuf, String> {
        let evidence = self.evidence()?;
        Ok(evidence.parent().unwrap_or(&evidence).to_path_buf())
    }

    fn evidence(&self) -> Result<PathBuf, String> {
        evidence_path(self.variable).ok_or_else(|| "HOME is not set".to_owned())
    }

    /// Lock one of larch's own files, waiting for it or not.
    fn lock(&self, name: &str, wait: bool) -> Result<PrivateFileLock, String> {
        let state = self.state()?;
        private_directories(&state).map_err(|error| format!("larch's state: {error}"))?;
        let root = TemporaryRoot::resolve(Some(&state)).map_err(|error| error.to_string())?;
        let path = root
            .confine(root.path().join(name), PathIntent::Cache)
            .map_err(|error| error.to_string())?;
        let lock = if wait {
            lock_private_file
        } else {
            try_lock_private_file
        };
        lock(&root, path.path()).map_err(|error| {
            if !wait && error.is_lock_failure() {
                "another sign-in is under way; finish or cancel that one first".to_owned()
            } else {
                error.to_string()
            }
        })
    }

    fn lock_state(&self) -> Result<PrivateFileLock, String> {
        self.lock("account-setup.lock", true)
    }

    fn document(&self) -> Result<Document, String> {
        let source = read_source(self.user_home).map_err(|error| error.for_operator())?;
        let entries = match &source {
            None => Vec::new(),
            Some(source) => {
                parse_accounts(source, self.user_home, self.vendors)
                    .map_err(|faults| {
                        let faults: Vec<_> =
                            faults.iter().map(AccountsFault::for_operator).collect();
                        format!("larch.toml: {}", faults.join("; "))
                    })?
                    .entries
            }
        };
        Ok(Document {
            entries,
            identity: identity(source.as_deref()),
        })
    }

    fn load(&self) -> Result<Option<Setup>, String> {
        let damaged =
            || "larch's record of the setup under way is damaged; cancel it to start again";
        match fs::read_to_string(self.state()?.join(OPERATION)) {
            Ok(text) => serde_json::from_str(&text)
                .ok()
                .filter(|setup: &Setup| setup.schema == SETUP_SCHEMA)
                .map(Some)
                .ok_or_else(|| damaged().to_owned()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(_) => Err(damaged().to_owned()),
        }
    }

    fn save(&self, setup: &Setup) -> Result<(), String> {
        let text = serde_json::to_string(setup).map_err(|error| error.to_string())?;
        write_private(&self.state()?.join(OPERATION), &text, 0o600)
    }

    fn vendor(&self, key: &str) -> Result<&'static dyn AccountVendor, String> {
        self.vendors
            .iter()
            .copied()
            .find(|vendor| vendor.key() == key)
            .ok_or_else(|| "larch knows no such vendor".to_owned())
    }

    fn request<'a>(
        &'a self,
        vendor: &'static dyn AccountVendor,
        home: &'a Path,
    ) -> LoginRequest<'a> {
        LoginRequest {
            vendors: self.vendors,
            vendor,
            home,
            user_home: self.user_home,
            variable: self.variable,
            timeout: LOGIN_TIMEOUT,
        }
    }

    /// What to tell the operator of a vendor whose command isn't there.
    fn missing(&self, vendor: &dyn AccountVendor) -> Option<String> {
        let path = (self.variable)("PATH").unwrap_or_default();
        let name = vendor.display_name();
        find_on_path(vendor, &path).is_none().then(|| {
            format!("the {name} command isn't installed; install {name} before you sign in to it")
        })
    }

    /// Whether `home` may be a managed one of `vendor`, by its files.
    fn fits(&self, vendor: &dyn AccountVendor, home: &Path) -> Result<(), String> {
        if vendor.role() == AccountRole::External {
            check_home(vendor, home)?;
        }
        if vendor.needs_private_home() {
            check_private(vendor, home, self.user_home)?;
        }
        Ok(())
    }

    async fn seen(
        &self,
        vendor: &'static dyn AccountVendor,
        home: &Path,
    ) -> Option<AccountReading> {
        directory_identity(home)?;
        self.fits(vendor, home).ok()?;
        inspect(self.request(vendor, home)).await
    }

    /// The sign-ins that are there, before anything is asked.
    async fn detect(
        &self,
        document: &Document,
        identities: &Identities,
        labels: &[String],
        named: &[(String, PathBuf)],
    ) -> Vec<Found> {
        let mut found: Vec<Found> = Vec::new();
        for vendor in self.vendors {
            let key = vendor.key();
            let mut homes: Vec<(PathBuf, Option<String>)> = document
                .entries
                .iter()
                .filter_map(|entry| {
                    Some((entry.homes.get(key)?.clone(), Some(entry.label.clone())))
                })
                .collect();
            let given = named.iter().filter(|(vendor, _)| vendor == key);
            homes.extend(given.map(|(_, home)| (home.clone(), None)));
            if !vendor.needs_private_home() {
                let selected = vendor.home_variable().and_then(self.variable);
                homes.extend(selected.map(|home| (PathBuf::from(home), None)));
                homes.push((vendor.default_home(self.user_home), None));
            }
            homes.extend(
                labels
                    .iter()
                    .map(|label| (self.usual_home(label, key), None)),
            );
            let mut looked = Vec::new();
            for (home, label) in homes {
                let Some(directory) = directory_identity(&home).filter(|_| home.is_absolute())
                else {
                    continue;
                };
                if looked.contains(&directory) {
                    continue;
                }
                looked.push(directory);
                let reading = self.seen(*vendor, &home).await;
                let Some(evidence) = reading.as_ref().and_then(evidence_of) else {
                    continue;
                };
                // Someone else in an account's directory is no login of it.
                if label.as_ref().is_some_and(|label| {
                    kept(identities, label, key).is_some_and(|before| before != evidence)
                }) {
                    continue;
                }
                found.push(Found {
                    vendor: key.to_owned(),
                    home,
                    evidence,
                    settled: label.is_some(),
                    label,
                });
            }
        }
        found
    }

    fn usual_home(&self, label: &str, key: &str) -> PathBuf {
        self.user_home.join(format!(".{key}-{label}"))
    }

    /// The first directory for a new login that no login or account has.
    fn new_home(&self, document: &Document, found: &[Found], label: &str, key: &str) -> PathBuf {
        let usual = self.usual_home(label, key);
        let taken = |home: &PathBuf| {
            found.iter().any(|found| found.home == *home)
                || document
                    .entries
                    .iter()
                    .any(|entry| entry.homes.get(key) == Some(home))
        };
        std::iter::once(usual.clone())
            .chain((2..100).map(|number| PathBuf::from(format!("{}-{number}", usual.display()))))
            .find(|home| !taken(home))
            .unwrap_or_else(|| PathBuf::from(format!("{}-{}", usual.display(), new_id())))
    }

    fn with_ground<T>(
        &self,
        setup: &Setup,
        document: &Document,
        identities: &Identities,
        named: Option<&(PathBuf, String)>,
        run: impl FnOnce(&Ground<'_>) -> T,
    ) -> T {
        run(&Ground {
            vendors: self.vendors,
            // A configured directory whose login ended is signed in to again.
            new_home: &|label, key| {
                document
                    .home(label, key)
                    .cloned()
                    .unwrap_or_else(|| self.new_home(document, &setup.found, label, key))
            },
            authorized: &|label, key| {
                document.home(label, key)?;
                kept(identities, label, key).map(str::to_owned)
            },
            inspect: &|_, _| named.cloned(),
        })
    }

    async fn report(
        &self,
        setup: &Setup,
        document: &Document,
        mut notes: Vec<String>,
    ) -> Result<SetupReport, String> {
        let asked = match setup.stage {
            Stage::Place { found } => {
                let found = &setup.found[found];
                Some((&found.vendor, &found.home))
            }
            Stage::Confirm { login } => {
                let login = &setup.logins[login];
                Some((&login.vendor, &login.home))
            }
            _ => None,
        };
        let moved = setup.interface == Interface::Terminal && self.interface == Interface::Session;
        let shown = match asked.filter(|_| !moved) {
            Some((vendor, home)) => self
                .seen(self.vendor(vendor)?, home)
                .await
                .and_then(|reading| Some(reading.identity?.confirmation())),
            None => None,
        };
        if setup.stage == Stage::Choose {
            notes.extend(
                self.vendors
                    .iter()
                    .filter_map(|vendor| self.missing(*vendor)),
            );
        }
        let next = if moved && !setup.stage.is_terminal() {
            notes.push(ELSEWHERE.to_owned());
            Next::Nothing
        } else {
            let none = Identities::new();
            self.with_ground(setup, document, &none, None, |ground| {
                setup.next(ground, &|_, _| shown.clone())
            })
        };
        Ok(SetupReport {
            schema: SETUP_SCHEMA,
            operation: Some(setup.id.clone()),
            revision: Some(setup.revision(&document.identity)),
            next,
            notes,
            accounts: Vec::new(),
        })
    }

    /// Every configured login's state. Changes nothing.
    ///
    /// # Errors
    ///
    /// Returns why the accounts can't be read.
    pub async fn check(&self) -> Result<SetupReport, String> {
        let document = self.document()?;
        Ok(Self::nothing(self.states(&document).await?))
    }

    async fn states(&self, document: &Document) -> Result<Vec<AccountState>, String> {
        let identities = read_evidence(&self.evidence()?)?;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_secs());
        let mut states = Vec::new();
        for entry in &document.entries {
            for vendor in self.vendors {
                let key = vendor.key();
                let Some(home) = entry.homes.get(key) else {
                    continue;
                };
                let confirmed = kept(&identities, &entry.label, key);
                let reading = self.seen(*vendor, home).await;
                let missing = self.missing(*vendor);
                let health = match &reading {
                    _ if missing.is_some() => AccountHealth::Unavailable,
                    _ if !uses_store(self.request(*vendor, home))
                        .await
                        .unwrap_or(false) =>
                    {
                        AccountHealth::Unsupported
                    }
                    Some(reading) => judge(reading, confirmed, now),
                    // The files alone say that no login is there.
                    None if directory_identity(home).is_none()
                        || self.fits(*vendor, home).is_err() =>
                    {
                        AccountHealth::SignedOut
                    }
                    None => AccountHealth::Unavailable,
                };
                let duplicate = reading
                    .as_ref()
                    .and_then(evidence_of)
                    .is_some_and(|seen| another(&identities, &entry.label, key, &seen).is_some());
                let report = AccountReport {
                    key,
                    name: vendor.display_name(),
                    health,
                    identity: None,
                    duplicate,
                };
                states.push(AccountState {
                    label: entry.label.clone(),
                    vendor: key,
                    name: vendor.display_name(),
                    state: if duplicate {
                        "duplicate-identity"
                    } else {
                        health.as_str()
                    },
                    usable: report.is_usable(),
                    repair: health.is_repaired_by_sign_in(),
                    detail: missing.unwrap_or_else(|| report.line()),
                });
            }
        }
        Ok(states)
    }

    /// Start or go on with an operation, and change the files of one whose
    /// logins are all confirmed.
    ///
    /// # Errors
    ///
    /// Returns why it can't be done; what was there stays.
    pub async fn plan(&self, begin: Begin) -> Result<SetupReport, String> {
        let left = self.clear_leftovers();
        let mut report = self.planned(begin).await?;
        report.notes.extend(left.err());
        Ok(report)
    }

    /// Stop and delete what a login that was killed left, unless one runs.
    fn clear_leftovers(&self) -> Result<(), String> {
        let Ok(_login) = self.lock(LOGIN_LOCK, false) else {
            return Ok(());
        };
        LoginRecord::of(&self.state()?).clear()
    }

    async fn planned(&self, begin: Begin) -> Result<SetupReport, String> {
        let _lock = self.lock_state()?;
        let loaded = self.load();
        if begin == Begin::Cancel && loaded.is_err() {
            fs::remove_file(self.state()?.join(OPERATION)).map_err(|error| error.to_string())?;
            return Ok(Self::nothing(Vec::new()));
        }
        let document = self.document()?;
        if let Some(mut setup) = loaded?.filter(|setup| !setup.stage.is_terminal()) {
            if begin == Begin::Cancel {
                setup = setup.cancelled();
                self.save(&setup)?;
                return self.report(&setup, &document, Vec::new()).await;
            }
            if begin == Begin::Continue || Self::is_same(&setup, &begin) {
                if self.interface == Interface::Terminal {
                    setup.interface = Interface::Terminal;
                    self.save(&setup)?;
                }
                if setup.stage == Stage::Apply && setup.interface == self.interface {
                    return self.apply(setup, document).await;
                }
                return self.report(&setup, &document, Vec::new()).await;
            }
            if setup
                .logins
                .iter()
                .any(|login| login.enters && login.state != LoginState::Pending)
            {
                return Err(
                    "another account operation is under way; go on with it or cancel it first"
                        .to_owned(),
                );
            }
        }
        if begin == Begin::Cancel {
            return Ok(Self::nothing(Vec::new()));
        }
        let (setup, accounts) = self.begin(begin, &document).await?;
        let mut report = match setup {
            Some(setup) => {
                self.save(&setup)?;
                self.report(&setup, &document, Vec::new()).await?
            }
            None => Self::nothing(Vec::new()),
        };
        report.accounts = accounts;
        Ok(report)
    }

    /// A new operation, `None` where every login works, and the logins'
    /// states where they were asked.
    async fn begin(
        &self,
        begin: Begin,
        document: &Document,
    ) -> Result<(Option<Setup>, Vec<AccountState>), String> {
        let identities = read_evidence(&self.evidence()?)?;
        let mut accounts = Vec::new();
        let setup = match begin {
            Begin::Continue if !document.entries.is_empty() => {
                accounts = self.states(document).await?;
                let logins: Vec<Login> = accounts
                    .iter()
                    .filter(|state| state.repair)
                    .filter_map(|state| {
                        Self::repair(document, &identities, &state.label, state.vendor)
                    })
                    .collect();
                if logins.is_empty() {
                    return Ok((None, accounts));
                }
                self.of_logins(document, Purpose::Repair, logins, true)
            }
            Begin::Repair { label, vendor } => {
                let login = Self::repair(document, &identities, &label, &vendor)
                    .ok_or("no account has that label and vendor")?;
                self.of_logins(document, Purpose::Repair, vec![login], false)
            }
            Begin::Replace { label, vendor } => {
                self.refuse_in_use(&label)?;
                let mut login = Self::repair(document, &identities, &label, &vendor)
                    .ok_or("no account has that label and vendor")?;
                login.authorized = None;
                login.home = self.new_home(document, &[], &label, &vendor);
                self.of_logins(document, Purpose::Replace, vec![login], false)
            }
            Begin::Remove { label } => {
                self.refuse_in_use(&label)?;
                let entry = document
                    .entries
                    .iter()
                    .find(|entry| entry.label == label)
                    .ok_or("no account has that label")?;
                let logins = entry
                    .homes
                    .iter()
                    .map(|(key, home)| Login {
                        label: label.clone(),
                        vendor: (*key).to_owned(),
                        home: home.clone(),
                        enters: false,
                        authorized: None,
                        state: LoginState::Confirmed {
                            evidence: String::new(),
                        },
                    })
                    .collect();
                self.of_logins(document, Purpose::Remove, logins, false)
            }
            Begin::Continue | Begin::Cancel => self.first(document, &identities, &[]).await,
            Begin::Setup(named) => self.first(document, &identities, &named).await,
        };
        Ok((Some(setup), accounts))
    }

    const fn nothing(accounts: Vec<AccountState>) -> SetupReport {
        SetupReport {
            schema: SETUP_SCHEMA,
            operation: None,
            revision: None,
            next: Next::Nothing,
            notes: Vec::new(),
            accounts,
        }
    }

    fn refuse_in_use(&self, label: &str) -> Result<(), String> {
        (self.in_use)(label)?.map_or(Ok(()), Err)
    }

    fn is_same(setup: &Setup, begin: &Begin) -> bool {
        let of = |purpose, label: &String, vendor: Option<&String>| {
            setup.purpose == purpose
                && setup.logins.iter().all(|login| {
                    login.label == *label && vendor.is_none_or(|vendor| login.vendor == *vendor)
                })
        };
        match begin {
            Begin::Setup(_) => setup.purpose == Purpose::Setup,
            Begin::Repair { label, vendor } => of(Purpose::Repair, label, Some(vendor)),
            Begin::Replace { label, vendor } => of(Purpose::Replace, label, Some(vendor)),
            Begin::Remove { label } => of(Purpose::Remove, label, None),
            Begin::Continue | Begin::Cancel => true,
        }
    }

    fn repair(
        document: &Document,
        identities: &Identities,
        label: &str,
        vendor: &str,
    ) -> Option<Login> {
        Some(Login {
            label: label.to_owned(),
            vendor: vendor.to_owned(),
            home: document.home(label, vendor)?.clone(),
            enters: true,
            authorized: kept(identities, label, vendor).map(str::to_owned),
            state: LoginState::Pending,
        })
    }

    fn of_logins(
        &self,
        document: &Document,
        purpose: Purpose,
        logins: Vec<Login>,
        offered: bool,
    ) -> Setup {
        let (id, document) = (new_id(), document.identity.clone());
        Setup::of_logins(id, self.interface, document, purpose, logins, offered)
    }

    async fn first(
        &self,
        document: &Document,
        identities: &Identities,
        named: &[(String, PathBuf)],
    ) -> Setup {
        let mut labels: Vec<String> = document
            .entries
            .iter()
            .map(|entry| entry.label.clone())
            .collect();
        for (offered, _) in OFFERED_LABELS {
            if labels.iter().all(|label| label != offered) {
                labels.push(offered.to_owned());
            }
        }
        let found = self.detect(document, identities, &labels, named).await;
        let document = document.identity.clone();
        Setup::new(new_id(), self.interface, document, labels, found)
    }

    /// The operation an answer or a login names, when it still stands so.
    fn named(&self, document: &Document, id: &str, revision: &str) -> Result<Setup, String> {
        self.load()?
            .filter(|setup| {
                setup.id == id
                    && setup.revision(&document.identity) == revision
                    && !(setup.interface == Interface::Terminal
                        && self.interface == Interface::Session)
            })
            .ok_or_else(|| SetupFault::Stale.to_string())
    }

    /// The sign-in of the directory the operator names in place of a found
    /// one, if the answers do.
    async fn directory_given(
        &self,
        setup: &Setup,
        answers: &Answers,
    ) -> Result<Option<(PathBuf, String)>, String> {
        if let Stage::Place { found } = setup.stage
            && let Some([place]) = answers.get("place").map(Vec::as_slice)
            && let Some(directory) = place.strip_prefix(DIRECTORY)
        {
            let vendor = self.vendor(&setup.found[found].vendor)?;
            let home = directory.strip_prefix("~/").map_or_else(
                || PathBuf::from(directory),
                |rest| self.user_home.join(rest),
            );
            if !home.is_absolute() {
                return Err("give the directory's absolute path".to_owned());
            }
            let reading = self.seen(vendor, &home).await;
            let evidence = reading.as_ref().and_then(evidence_of).ok_or_else(|| {
                format!("that directory has no {} sign-in", vendor.display_name())
            })?;
            return Ok(Some((home, evidence)));
        }
        Ok(None)
    }

    /// Take the operator's answers to what the operation asked at `revision`.
    ///
    /// # Errors
    ///
    /// Returns why they were not taken; the operation stands as before.
    pub async fn confirm(
        &self,
        id: &str,
        revision: &str,
        answers: &Answers,
    ) -> Result<SetupReport, String> {
        let _lock = self.lock_state()?;
        let document = self.document()?;
        let setup = self.named(&document, id, revision)?;
        let identities = read_evidence(&self.evidence()?)?;
        let named = self.directory_given(&setup, answers).await?;
        let setup = self
            .with_ground(&setup, &document, &identities, named.as_ref(), |ground| {
                setup.answer(answers, ground)
            })
            .map_err(|fault| fault.to_string())?;
        self.save(&setup)?;
        self.report(&setup, &document, Vec::new()).await
    }

    /// Run the login the operation waits for, and take who signed in.
    ///
    /// # Errors
    ///
    /// Returns why there was no login to run, or another took its place.
    pub async fn login(
        &self,
        id: &str,
        revision: &str,
        operator: &dyn OperatorPort,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<SetupReport, String> {
        let _login = self.lock(LOGIN_LOCK, false)?;
        let (setup, document) = {
            let _lock = self.lock_state()?;
            let document = self.document()?;
            (self.named(&document, id, revision)?, document)
        };
        let Stage::Enter { login } = setup.stage else {
            return Err(SetupFault::Stale.to_string());
        };
        let entry = &setup.logins[login];
        let vendor = self.vendor(&entry.vendor)?;
        let request = self.request(vendor, &entry.home);
        let seen = match self.enter(request, operator, cancellation).await {
            Ok(seen) => seen,
            Err(why) => return self.report(&setup, &document, vec![why]).await,
        };
        let _lock = self.lock_state()?;
        let document = self.document()?;
        let setup = self.named(&document, id, revision)?;
        let identities = read_evidence(&self.evidence()?)?;
        let entered = another(&identities, &entry.label, &entry.vendor, &seen).map_or_else(
            || setup.entered(&seen),
            |label| Err(SetupFault::Duplicate { label }),
        );
        match entered {
            Ok(setup) => {
                self.save(&setup)?;
                self.report(&setup, &document, Vec::new()).await
            }
            Err(fault) => {
                self.report(&setup, &document, vec![fault.to_string()])
                    .await
            }
        }
    }

    async fn enter(
        &self,
        request: LoginRequest<'_>,
        operator: &dyn OperatorPort,
        cancellation: &dyn ProcessCancellation,
    ) -> Result<String, String> {
        let name = request.vendor.display_name();
        if let Some(why) = self.missing(request.vendor) {
            return Err(why);
        }
        if directory_identity(request.home).is_none() {
            private_directories(request.home)
                .map_err(|error| format!("the account's directory: {}", error.kind()))?;
        }
        if !uses_store(request).await.unwrap_or(false) {
            return Err(format!(
                "the installed {name} can't keep a login apart; update {name}, then try again"
            ));
        }
        let record = LoginRecord::of(&self.state()?);
        sign_in(request, operator, &record, cancellation)
            .await
            .map_err(|failure| failure.to_string())?;
        self.fits(request.vendor, request.home)?;
        inspect(request)
            .await
            .as_ref()
            .and_then(evidence_of)
            .ok_or_else(|| format!("{name} did not say who signed in; try again"))
    }

    /// Change the files of an operation whose logins are all confirmed. Each
    /// step may be made again after an interruption.
    async fn apply(&self, setup: Setup, document: Document) -> Result<SetupReport, String> {
        let state = self.state()?;
        let launchers = Launchers {
            state: &state,
            user_home: self.user_home,
        };
        let mut notes = Vec::new();
        for label in &setup.labels {
            if matches!(setup.purpose, Purpose::Remove | Purpose::Replace) {
                self.refuse_in_use(label)?;
            }
        }
        let host = self
            .vendors
            .iter()
            .copied()
            .find(|vendor| vendor.role() == AccountRole::Host);
        if setup.purpose == Purpose::Remove {
            for label in &setup.labels {
                notes.extend(self.remove(label, host, &launchers)?);
            }
            return self.done(&setup, notes).await;
        }
        let mut seen = Vec::new();
        for login in &setup.logins {
            let vendor = self.vendor(&login.vendor)?;
            seen.push(
                self.seen(vendor, &login.home)
                    .await
                    .as_ref()
                    .and_then(evidence_of),
            );
        }
        let rechecked = setup.rechecked(&seen);
        if rechecked.stage != Stage::Apply {
            self.save(&rechecked)?;
            notes.push("a sign-in changed after it was confirmed; sign in to it again".to_owned());
            return self.report(&rechecked, &document, notes).await;
        }
        let homes = self.changed_homes(&setup, &document)?;
        for login in &setup.logins {
            if host.is_some_and(|host| host.key() == login.vendor) {
                notes.extend(enable_larch(&login.home)?);
            }
        }
        edit_document(self.user_home, &document.identity, |source| {
            homes
                .iter()
                .try_fold(source.to_owned(), |text, (label, homes)| {
                    with_entry(&text, label, homes, self.vendors)
                })
        })?;
        // The file first: evidence of a label it does not have is dropped.
        change_evidence(&self.evidence()?, |identities| {
            for (login, seen) in setup.logins.iter().zip(seen) {
                if let Some(seen) = seen {
                    let vendors = identities.entry(login.label.clone()).or_default();
                    vendors.insert(login.vendor.clone(), seen);
                }
            }
        })?;
        if let Some(host) = host {
            for entry in &self.document()?.entries {
                if let Some(home) = entry.homes.get(host.key()) {
                    let text = account_launcher(self.vendors, host, home, self.user_home);
                    notes.extend(launchers.write(&launcher_name(host, &entry.label), &text)?);
                }
            }
        }
        notes.extend(self.install_launcher()?);
        self.done(&setup, notes).await
    }

    /// Take one account out, and the launcher larch wrote for it.
    fn remove(
        &self,
        label: &str,
        host: Option<&dyn AccountVendor>,
        launchers: &Launchers<'_>,
    ) -> Result<Option<String>, String> {
        let now = self.document()?.identity;
        edit_document(self.user_home, &now, |source| without_entry(source, label))?;
        change_evidence(&self.evidence()?, |identities| {
            identities.remove(label);
        })?;
        host.map_or(Ok(None), |host| {
            launchers.remove(&launcher_name(host, label))
        })
    }

    /// The directories the operator's file does not have yet, by label.
    fn changed_homes<'a>(
        &self,
        setup: &'a Setup,
        document: &Document,
    ) -> Result<BTreeMap<&'a str, BTreeMap<&'static str, String>>, String> {
        let mut homes: BTreeMap<&'a str, BTreeMap<&'static str, String>> = BTreeMap::new();
        for login in &setup.logins {
            let key = self.vendor(&login.vendor)?.key();
            let current = document.home(&login.label, key);
            if current == Some(&login.home) {
                continue;
            }
            if current.is_some() && setup.purpose != Purpose::Replace {
                return Err(format!(
                    "the {} account has another {key} directory now; cancel this operation and start again",
                    login.label
                ));
            }
            homes
                .entry(&login.label)
                .or_default()
                .insert(key, spelled(&login.home, self.user_home));
        }
        Ok(homes)
    }

    /// Write the terminal's launcher. Returns what the operator should know.
    ///
    /// # Errors
    ///
    /// Returns why it can't be written.
    pub fn install_launcher(&self) -> Result<Vec<String>, String> {
        let state = self.state()?;
        let launchers = Launchers {
            state: &state,
            user_home: self.user_home,
        };
        let text = accounts_launcher(self.vendors);
        let mut notes: Vec<String> = launchers
            .write(ACCOUNTS_LAUNCHER, &text)?
            .into_iter()
            .collect();
        let directory = self.user_home.join(LAUNCHER_DIRECTORY);
        let path = (self.variable)("PATH").unwrap_or_default();
        if !std::env::split_paths(&path).any(|entry| entry == directory) {
            notes.push(format!(
                "~/{LAUNCHER_DIRECTORY} is not on your PATH; run the commands there by their whole path, as {}",
                directory.join(ACCOUNTS_LAUNCHER).display()
            ));
        }
        Ok(notes)
    }

    async fn done(&self, setup: &Setup, notes: Vec<String>) -> Result<SetupReport, String> {
        let mut setup = setup.clone();
        setup.stage = Stage::Done;
        self.save(&setup)?;
        self.report(&setup, &self.document()?, notes).await
    }
}

fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}
