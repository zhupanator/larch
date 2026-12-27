//! The one procedure that sets up, repairs, replaces and removes accounts.
//!
//! A [`Setup`] is an operation under way. It says what is next, a question or
//! a sign-in, and takes the operator's answer or a login's result. The skill
//! and the terminal both ask what it says to ask, so neither decides anything.
//! Each answer names the operation and its revision, which any change of the
//! state or of the evidence under it changes. Nothing here reads a file,
//! starts a process or knows a vendor by name.

use super::{AccountRole, AccountVendor, DirectoryIdentity};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    error::Error,
    fmt,
    path::{Path, PathBuf},
};

/// The version of the state file and of the result the skill reads.
pub const SETUP_SCHEMA: u32 = 1;
/// The labels a first setup offers, with the words an operator reads.
pub const OFFERED_LABELS: [(&str, &str); 2] = [("private", "Private"), ("corporate", "Corporate")];

pub const YES: &str = "yes";
pub const AGAIN: &str = "again";
pub const CANCEL: &str = "cancel";
/// No label can be this answer or [`MORE`], which stand beside labels.
pub const LEAVE: &str = ":leave";
pub const HERE: &str = "here";
pub const TERMINAL: &str = "terminal";
/// Before a directory the operator names in place of an offered one.
pub const DIRECTORY: &str = "dir:";
/// More of the accounts a found sign-in may belong to.
pub const MORE: &str = ":more";

/// The most choices of a question, and questions asked together, that every
/// interface can show; a question also has two choices at least.
const CHOICES: usize = 4;
const QUESTIONS: usize = 4;
/// The most logins one repair offers.
pub const OFFER_LIMIT: usize = CHOICES * QUESTIONS;

/// Where the operator answers.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Interface {
    /// In a session, which also reads what it shows.
    Session,
    Terminal,
}

/// What the operator asked for.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Purpose {
    Setup,
    /// Sign in again as the same user and workspace.
    Repair,
    /// Sign in as someone else, in a new directory.
    Replace,
    Remove,
}

/// A sign-in that was there before the operation.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Found {
    pub vendor: String,
    pub home: PathBuf,
    /// The identity's evidence, which names no one.
    pub evidence: String,
    /// The entry that already has it, or where the operator placed it.
    pub label: Option<String>,
    /// Whether the operator has nothing more to say of it.
    pub settled: bool,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case", tag = "is")]
pub enum LoginState {
    Pending,
    /// Signed in, and not yet confirmed.
    Entered {
        evidence: String,
    },
    Confirmed {
        evidence: String,
    },
}

/// The directory an operation took for a login.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Taken {
    pub directory: DirectoryIdentity,
    /// Whether the last sign-in there failed and left nothing. What is in it
    /// since then is another's.
    pub left_empty: bool,
}

/// One vendor's login of one entry.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Login {
    pub label: String,
    pub vendor: String,
    pub home: PathBuf,
    /// Whether this operation signs in, rather than keeping what is there.
    pub enters: bool,
    /// Whether the operator's file already names the directory for this login.
    pub named: bool,
    /// Whether the directory is this login's already: the file names it or
    /// the operator adopted it. Any other one is taken only while it is
    /// missing or empty.
    pub own: bool,
    /// The directory this operation took for the login, just before it signed
    /// in there. No other one in its place is the login's.
    pub taken: Option<Taken>,
    /// The identity the login must have, where the account already has one.
    pub authorized: Option<String>,
    pub state: LoginState,
}

/// A file's identity on its file system: device and inode.
pub type FileIdentity = (u64, u64);

/// How far an operation is with its change of the operator's file, so that
/// what it did itself is told from what someone else did.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case", tag = "is")]
pub enum Written {
    #[default]
    No,
    /// The new text, which `document` names, is on the disk as `file` and is
    /// about to take the place of the operator's file.
    Begun {
        document: String,
        file: FileIdentity,
    },
    Done,
}

impl Written {
    /// Whether the operation made the change, where the operator's file is
    /// `document` and `there`. Someone else's file may say the same.
    #[must_use]
    pub fn is_made(&self, document: &str, there: Option<FileIdentity>) -> bool {
        match self {
            Self::No => false,
            Self::Begun {
                document: written,
                file,
            } => written == document && there == Some(*file),
            Self::Done => true,
        }
    }
}

/// Where the operation stands.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case", tag = "at")]
pub enum Stage {
    /// Which accounts have which vendors, a part of the questions at a time.
    Choose {
        page: usize,
    },
    /// Which of the logins that don't work are to be repaired.
    Offer,
    Disclose,
    /// Whose a found sign-in is, a part of the accounts at a time.
    Place {
        found: usize,
        page: usize,
    },
    /// Whether the sign-in of a vendor, by its place among them, is in a
    /// directory larch did not find.
    Look {
        vendor: usize,
    },
    Start,
    Enter {
        login: usize,
    },
    Confirm {
        login: usize,
    },
    /// Everything is confirmed; the files are still to be changed.
    Apply,
    Done,
    Cancelled,
}

impl Stage {
    /// Whether the operation is over.
    #[must_use]
    pub const fn is_terminal(self) -> bool {
        match self {
            Self::Done | Self::Cancelled => true,
            Self::Choose { .. }
            | Self::Offer
            | Self::Disclose
            | Self::Place { .. }
            | Self::Look { .. }
            | Self::Start
            | Self::Enter { .. }
            | Self::Confirm { .. }
            | Self::Apply => false,
        }
    }
}

/// An operation under way. Its file is private and names no identity.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Setup {
    pub schema: u32,
    pub id: String,
    pub purpose: Purpose,
    pub interface: Interface,
    pub stage: Stage,
    /// The identity of the operator's file the operation was planned by.
    pub document: String,
    /// The labels it is about, in the order they are shown.
    pub labels: Vec<String>,
    /// The vendors chosen for each label.
    pub choice: BTreeMap<String, BTreeSet<String>>,
    pub found: Vec<Found>,
    pub logins: Vec<Login>,
    /// The directories of the account a replacement or a removal is about, by
    /// vendor, as they were when the operator was asked.
    pub entry: BTreeMap<String, PathBuf>,
    /// The directories the operator gave a setup to look for sign-ins in, by
    /// vendor.
    pub given: Vec<(String, PathBuf)>,
    pub written: Written,
    /// The vendors whose sign-in the operator said is in no other directory.
    pub looked: BTreeSet<String>,
    /// How often a sign-in was turned back, so that no answer to an earlier
    /// one counts for a later one.
    pub attempt: u32,
    /// Whether the operator let the session read identities.
    pub disclosed: bool,
    /// Whether the operator said to start.
    pub started: bool,
}

/// Why an answer or a result was not taken. The operation stays as it was.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SetupFault {
    /// Another operation, or an earlier state of this one.
    Stale,
    /// No answer to the question that is open.
    Answer,
    /// The label has no login of the vendor larch runs under.
    HostMissing { label: String, vendor: &'static str },
    /// Nothing was chosen.
    Nothing,
    /// A repair signed in as someone else.
    AnotherIdentity,
    /// Another entry already has this identity.
    Duplicate { label: String },
}

impl fmt::Display for SetupFault {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Stale => formatter.write_str(
                "this answer is for an earlier state; ask what is next and answer that",
            ),
            Self::Answer => formatter.write_str("this is no answer to the open question"),
            Self::HostMissing { label, vendor } => {
                write!(formatter, "the {label} account needs a {vendor} sign-in too")
            }
            Self::Nothing => formatter.write_str("choose at least one account"),
            Self::AnotherIdentity => formatter.write_str(
                "this is another user or workspace than the account's; sign in as the same one, or ask to replace the login",
            ),
            Self::Duplicate { label } => {
                write!(formatter, "the {label} account already has this sign-in")
            }
        }
    }
}

impl Error for SetupFault {}

/// One offered answer.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Choice {
    pub answer: String,
    pub label: String,
}

/// One multiple-choice question.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Question {
    /// Names the question in an answer.
    pub id: String,
    pub text: String,
    /// Whether several answers may be given, or none.
    pub multiple: bool,
    pub choices: Vec<Choice>,
    /// Whether [`DIRECTORY`] and a path is an answer too.
    pub directory: bool,
}

/// What may be done next, and nothing else may.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case", tag = "do")]
pub enum Next {
    /// Ask these together.
    Ask {
        questions: Vec<Question>,
    },
    /// Run the login command and wait for it.
    Login {
        instruction: String,
    },
    /// The files are changed by the next plan command.
    Apply,
    Nothing,
}

/// Answers by question id.
pub type Answers = BTreeMap<String, Vec<String>>;

/// Reads the login of a directory: the directory, as it is kept, and the
/// identity's evidence.
pub type Inspect<'a> = dyn Fn(&'static dyn AccountVendor, &str) -> Option<(PathBuf, String)> + 'a;

/// What a transition needs to know of the machine.
pub struct Ground<'a> {
    pub vendors: &'a [&'static dyn AccountVendor],
    /// A directory for a new login of a vendor under a label, that nothing
    /// uses yet.
    pub new_home: &'a dyn Fn(&str, &str) -> PathBuf,
    /// The evidence confirmed earlier for the login of a vendor under a label.
    pub authorized: &'a dyn Fn(&str, &str) -> Option<String>,
    /// Whether the operator's file names a directory for a label and vendor.
    pub configured: &'a dyn Fn(&str, &str) -> bool,
    /// The evidence of the login in a directory the operator named.
    pub inspect: &'a Inspect<'a>,
}

impl Ground<'_> {
    fn vendor(&self, key: &str) -> Option<&'static dyn AccountVendor> {
        self.vendors
            .iter()
            .copied()
            .find(|vendor| vendor.key() == key)
    }

    fn name<'a>(&self, key: &'a str) -> &'a str {
        self.vendor(key).map_or(key, |vendor| vendor.display_name())
    }
}

/// How an operator reads a label.
#[must_use]
pub fn shown_label(label: &str) -> &str {
    OFFERED_LABELS
        .iter()
        .find(|(offered, _)| *offered == label)
        .map_or(label, |(_, shown)| *shown)
}

fn one<'a>(answers: &'a Answers, id: &str) -> Result<&'a str, SetupFault> {
    match answers.get(id).map(Vec::as_slice) {
        Some([answer]) if answers.len() == 1 => Ok(answer),
        _ => Err(SetupFault::Answer),
    }
}

/// `items` in as few groups of two to [`CHOICES`] as hold them all.
fn groups<T>(items: &[T]) -> Vec<&[T]> {
    let count = items.len().div_ceil(CHOICES);
    let mut rest = items;
    (0..count)
        .map(|group| {
            let (one, left) = rest.split_at(rest.len().div_ceil(count - group));
            rest = left;
            one
        })
        .collect()
}

/// The id of the `group`th question about `name`.
fn numbered(name: &str, group: usize) -> String {
    if group == 0 {
        name.to_owned()
    } else {
        format!("{name}-{}", group + 1)
    }
}

/// What names a login in an answer.
fn login_answer(login: &Login) -> String {
    format!("{}/{}", login.label, login.vendor)
}

impl Setup {
    /// A setup of the accounts `labels`, which knows the sign-ins `found`.
    #[must_use]
    pub const fn new(
        id: String,
        interface: Interface,
        document: String,
        labels: Vec<String>,
        found: Vec<Found>,
    ) -> Self {
        Self {
            schema: SETUP_SCHEMA,
            id,
            purpose: Purpose::Setup,
            interface,
            stage: Stage::Choose { page: 0 },
            document,
            labels,
            choice: BTreeMap::new(),
            found,
            logins: Vec::new(),
            entry: BTreeMap::new(),
            given: Vec::new(),
            written: Written::No,
            looked: BTreeSet::new(),
            attempt: 0,
            disclosed: false,
            started: false,
        }
    }

    /// An operation on `logins` alone. `offered` ones the operator still has
    /// to choose from.
    #[must_use]
    pub fn of_logins(
        id: String,
        interface: Interface,
        document: String,
        purpose: Purpose,
        logins: Vec<Login>,
        offered: bool,
    ) -> Self {
        let mut labels: Vec<String> = Vec::new();
        for login in &logins {
            if !labels.contains(&login.label) {
                labels.push(login.label.clone());
            }
        }
        let mut setup = Self::new(id, interface, document, labels, Vec::new());
        setup.purpose = purpose;
        setup.logins = logins;
        setup.stage = if offered {
            Stage::Offer
        } else {
            setup.disclosed_or(Stage::Start)
        };
        setup
    }

    /// `stage`, or first the question whether a session may read identities.
    fn disclosed_or(&self, stage: Stage) -> Stage {
        if self.interface == Interface::Session
            && self.purpose != Purpose::Remove
            && !self.disclosed
        {
            Stage::Disclose
        } else {
            stage
        }
    }

    /// Where the operation goes on once identities may be shown.
    fn after_disclosure(&mut self, ground: &Ground<'_>) -> Stage {
        if self.started {
            self.next_login()
        } else if self.purpose == Purpose::Setup {
            self.place_from(0, ground)
        } else {
            Stage::Start
        }
    }

    /// The operation as a terminal takes it over, where no session reads who
    /// is signed in.
    #[must_use]
    pub fn in_terminal(&self, ground: &Ground<'_>) -> Self {
        let mut next = self.clone();
        next.interface = Interface::Terminal;
        if next.stage == Stage::Disclose {
            next.stage = next.after_disclosure(ground);
        }
        next
    }

    /// End the operation, at any point before its files are changed.
    #[must_use]
    pub fn cancelled(&self) -> Self {
        let mut next = self.clone();
        if !next.stage.is_terminal() {
            next.stage = Stage::Cancelled;
        }
        next
    }

    /// The operation with what its logins are found to be `seen` as, just
    /// before its files are changed: one that isn't the confirmed identity any
    /// more is to be made again.
    #[must_use]
    pub fn rechecked(&self, seen: &[Option<String>]) -> Self {
        let mut next = self.clone();
        for (login, seen) in next.logins.iter_mut().zip(seen) {
            if let LoginState::Confirmed { evidence } = &login.state
                && seen.as_ref() != Some(evidence)
            {
                login.state = LoginState::Pending;
                login.enters = true;
                next.attempt += 1;
            }
        }
        next.stage = next.next_login();
        if next.stage != Stage::Apply {
            next.stage = next.disclosed_or(next.stage);
        }
        next
    }

    /// Whether `answers` say whose the sign-in of [`Self::asked`] is.
    #[must_use]
    pub fn settles(&self, answers: &Answers) -> bool {
        let given = |id| answers.get(id).into_iter().flatten();
        match self.stage {
            Stage::Place { .. } => given("place").any(|answer| {
                !matches!(answer.as_str(), LEAVE | MORE) && !answer.starts_with(DIRECTORY)
            }),
            Stage::Confirm { .. } => given("identity").any(|answer| answer == YES),
            _ => false,
        }
    }

    /// The sign-in the open question shows: its vendor, its directory and the
    /// evidence of the identity it is asked about.
    #[must_use]
    pub fn asked(&self) -> Option<(&str, &Path, &str)> {
        match self.stage {
            Stage::Place { found, .. } => {
                let found = &self.found[found];
                Some((&found.vendor, &found.home, &found.evidence))
            }
            Stage::Confirm { login } => {
                let login = &self.logins[login];
                match &login.state {
                    LoginState::Entered { evidence } => {
                        Some((&login.vendor, &login.home, evidence))
                    }
                    LoginState::Pending | LoginState::Confirmed { .. } => None,
                }
            }
            _ => None,
        }
    }

    /// The operation when the sign-in of [`Self::asked`] is found to be
    /// another, `seen`, or none any more: a login is made again, and of a
    /// found one the operator is asked anew.
    #[must_use]
    pub fn refaced(&self, seen: Option<&str>, ground: &Ground<'_>) -> Self {
        let mut next = self.clone();
        next.attempt += 1;
        match self.stage {
            Stage::Place { found, .. } => {
                if let Some(seen) = seen {
                    seen.clone_into(&mut next.found[found].evidence);
                } else {
                    next.found[found].settled = true;
                }
                next.stage = next.place_from(found, ground);
            }
            Stage::Confirm { login } => {
                next.logins[login].state = LoginState::Pending;
                next.stage = Stage::Enter { login };
            }
            _ => {}
        }
        next
    }

    /// Names this state and the operator's file under it, `document`.
    #[must_use]
    pub fn revision(&self, document: &str) -> String {
        let state = serde_json::to_string(self).unwrap_or_default();
        let mut digest = crate::hex_lower(&Sha256::digest(format!("{state}\n{document}")));
        digest.truncate(16);
        digest
    }

    /// Take the operator's answers to the open question.
    ///
    /// # Errors
    ///
    /// Returns why they were not taken.
    pub fn answer(&self, answers: &Answers, ground: &Ground<'_>) -> Result<Self, SetupFault> {
        let mut next = self.clone();
        match self.stage {
            Stage::Choose { page } => {
                if next.choose(page, answers, ground)? {
                    next.stage = Stage::Choose { page: page + 1 };
                    return Ok(next);
                }
                next.stage = next.place_from(0, ground);
                // Placing and confirming both show who is signed in.
                if next.stage != Stage::Start || next.logins.iter().any(|login| login.enters) {
                    next.stage = next.disclosed_or(next.stage);
                }
            }
            Stage::Offer => {
                next.offered(answers, ground)?;
            }
            Stage::Disclose => match one(answers, "disclose")? {
                HERE => {
                    next.disclosed = true;
                    next.stage = next.after_disclosure(ground);
                }
                TERMINAL => return Ok(next.in_terminal(ground)),
                CANCEL => next.stage = Stage::Cancelled,
                _ => return Err(SetupFault::Answer),
            },
            Stage::Place { found, page } => match one(answers, "place")? {
                MORE if next.placing(found).len() > 1 => {
                    let page = (page + 1) % next.placing(found).len();
                    next.stage = Stage::Place { found, page };
                }
                given => {
                    next.place(found, given, ground)?;
                    next.stage = next.place_from(found, ground);
                }
            },
            Stage::Look { vendor } => next.look(vendor, one(answers, "directory")?, ground)?,
            Stage::Start => match one(answers, "start")? {
                YES => {
                    next.started = true;
                    next.stage = next.next_login();
                }
                CANCEL => next.stage = Stage::Cancelled,
                _ => return Err(SetupFault::Answer),
            },
            Stage::Confirm { login } => next.confirm(login, one(answers, "identity")?)?,
            Stage::Enter { .. } if one(answers, "login")? == CANCEL => {
                next.stage = Stage::Cancelled;
            }
            Stage::Enter { .. } | Stage::Apply | Stage::Done | Stage::Cancelled => {
                return Err(SetupFault::Answer);
            }
        }
        Ok(next)
    }

    /// Keep the logins the operator wants repaired, of those offered.
    fn offered(&mut self, answers: &Answers, ground: &Ground<'_>) -> Result<(), SetupFault> {
        let questions = self.offer(ground);
        let mut chosen: Vec<&String> = Vec::new();
        for (id, given) in answers {
            let question = questions.iter().find(|question| question.id == *id);
            let offered = |answer: &String| {
                question.is_some_and(|question| {
                    question
                        .choices
                        .iter()
                        .any(|choice| choice.answer == *answer)
                })
            };
            if question.is_none() || !given.iter().all(offered) {
                return Err(SetupFault::Answer);
            }
            chosen.extend(given);
        }
        if answers.is_empty() || chosen.len() > 1 && chosen.iter().any(|one| *one == LEAVE) {
            return Err(SetupFault::Answer);
        }
        self.logins
            .retain(|login| chosen.contains(&&login_answer(login)));
        self.stage = if self.logins.is_empty() {
            Stage::Cancelled
        } else {
            self.disclosed_or(Stage::Start)
        };
        Ok(())
    }

    /// Take the answer whether a sign-in of a vendor is in another directory.
    fn look(&mut self, vendor: usize, given: &str, ground: &Ground<'_>) -> Result<(), SetupFault> {
        let vendor = ground.vendors.get(vendor).ok_or(SetupFault::Answer)?;
        match given {
            YES => {
                self.looked.insert(vendor.key().to_owned());
            }
            CANCEL => {
                self.stage = Stage::Cancelled;
                return Ok(());
            }
            given => {
                let directory = given.strip_prefix(DIRECTORY).ok_or(SetupFault::Answer)?;
                self.name(self.found.len(), *vendor, directory, ground)?;
            }
        }
        self.stage = self.place_from(0, ground);
        Ok(())
    }

    /// Take the answer whether a login is the right account's.
    fn confirm(&mut self, login: usize, given: &str) -> Result<(), SetupFault> {
        let entry = &mut self.logins[login];
        match (given, &entry.state) {
            (YES, LoginState::Entered { evidence }) => {
                entry.state = LoginState::Confirmed {
                    evidence: evidence.clone(),
                };
                self.stage = self.next_login();
            }
            (AGAIN, _) => {
                entry.state = LoginState::Pending;
                self.attempt += 1;
                self.stage = Stage::Enter { login };
            }
            (CANCEL, _) => {
                entry.state = LoginState::Pending;
                self.stage = Stage::Cancelled;
            }
            _ => return Err(SetupFault::Answer),
        }
        Ok(())
    }

    /// Take the identity of the login that was just completed.
    ///
    /// # Errors
    ///
    /// Returns why it can't be confirmed; the login is still to be made.
    pub fn entered(&self, evidence: &str) -> Result<Self, SetupFault> {
        let Stage::Enter { login } = self.stage else {
            return Err(SetupFault::Stale);
        };
        let entry = &self.logins[login];
        if entry
            .authorized
            .as_deref()
            .is_some_and(|before| before != evidence)
        {
            return Err(SetupFault::AnotherIdentity);
        }
        self.refuse_duplicate(login, &entry.vendor, evidence)?;
        let mut next = self.clone();
        next.logins[login].state = LoginState::Entered {
            evidence: evidence.to_owned(),
        };
        next.stage = Stage::Confirm { login };
        Ok(next)
    }

    fn refuse_duplicate(&self, own: usize, vendor: &str, seen: &str) -> Result<(), SetupFault> {
        let other = self.logins.iter().enumerate().find(|(index, login)| {
            *index != own
                && login.vendor == vendor
                && matches!(&login.state, LoginState::Entered { evidence } | LoginState::Confirmed { evidence } if evidence == seen)
        });
        other.map_or(Ok(()), |(_, login)| {
            Err(SetupFault::Duplicate {
                label: login.label.clone(),
            })
        })
    }

    /// Take the answers to one page of the questions, and return whether
    /// another one follows.
    fn choose(
        &mut self,
        page: usize,
        answers: &Answers,
        ground: &Ground<'_>,
    ) -> Result<bool, SetupFault> {
        let asked = self.matrix(ground);
        let asked: Vec<&[(&str, Question)]> = asked.chunks(QUESTIONS).collect();
        let questions = asked.get(page).ok_or(SetupFault::Answer)?;
        let mut choice = self.choice.clone();
        for (id, labels) in answers {
            let (key, question) = questions
                .iter()
                .find(|(_, question)| question.id == *id)
                .ok_or(SetupFault::Answer)?;
            for label in labels {
                if !question
                    .choices
                    .iter()
                    .any(|choice| choice.answer == *label)
                {
                    return Err(SetupFault::Answer);
                }
                let vendors = choice.entry(label.clone()).or_default();
                vendors.insert((*key).to_owned());
            }
        }
        // The vendor larch runs under comes first, and no account goes
        // without it.
        let host = |(key, _): &(&str, Question)| {
            let vendor = ground.vendor(key);
            vendor.is_some_and(|vendor| vendor.role() == AccountRole::Host)
        };
        let later = asked[page + 1..].concat().iter().any(host);
        if choice.is_empty() && !later {
            return Err(SetupFault::Nothing);
        }
        for host in ground
            .vendors
            .iter()
            .filter(|vendor| vendor.role() == AccountRole::Host)
        {
            if let Some((label, _)) = choice
                .iter()
                .find(|(_, chosen)| !chosen.contains(host.key()))
            {
                return Err(SetupFault::HostMissing {
                    label: shown_label(label).to_owned(),
                    vendor: host.display_name(),
                });
            }
        }
        self.choice = choice;
        Ok(page + 1 < asked.len())
    }

    /// The first found sign-in from `from` on that the operator must place.
    fn unplaced(&self, from: usize) -> Option<usize> {
        (from..self.found.len()).find(|index| {
            let found = &self.found[*index];
            !found.settled && !self.open_labels(&found.vendor).is_empty()
        })
    }

    /// The labels that have chosen `vendor` and have no login of it yet.
    fn open_labels(&self, vendor: &str) -> Vec<&str> {
        let taken = |label: &str| {
            self.found
                .iter()
                .any(|found| found.vendor == vendor && found.label.as_deref() == Some(label))
        };
        self.labels
            .iter()
            .map(String::as_str)
            .filter(|label| {
                self.choice
                    .get(*label)
                    .is_some_and(|chosen| chosen.contains(vendor))
            })
            .filter(|label| !taken(label))
            .collect()
    }

    fn place_from(&mut self, from: usize, ground: &Ground<'_>) -> Stage {
        if let Some(found) = self.unplaced(from) {
            // Its question takes another directory too.
            self.looked.insert(self.found[found].vendor.clone());
            return Stage::Place { found, page: 0 };
        }
        // A session is given directories before it asks anything.
        let unseen = |vendor: &&dyn AccountVendor| {
            self.interface == Interface::Terminal
                && !self.looked.contains(vendor.key())
                && self
                    .open_labels(vendor.key())
                    .iter()
                    .any(|label| !(ground.configured)(label, vendor.key()))
        };
        let unseen = ground.vendors.iter().position(unseen);
        unseen.map_or_else(|| self.planned(ground), |vendor| Stage::Look { vendor })
    }

    /// The accounts a found sign-in may belong to, as they are asked about.
    fn placing(&self, found: usize) -> Vec<Vec<&str>> {
        let open = self.open_labels(&self.found[found].vendor);
        // Beside them stands the answer to leave it alone, and to see more.
        let most = if open.len() < CHOICES {
            CHOICES - 1
        } else {
            CHOICES - 2
        };
        open.chunks(most).map(<[&str]>::to_vec).collect()
    }

    /// Take the directory the operator names for a sign-in of `vendor`, to
    /// ask about it as the found one at `index`.
    fn name(
        &mut self,
        index: usize,
        vendor: &'static dyn AccountVendor,
        directory: &str,
        ground: &Ground<'_>,
    ) -> Result<(), SetupFault> {
        let (home, evidence) = (ground.inspect)(vendor, directory).ok_or(SetupFault::Answer)?;
        if self
            .found
            .iter()
            .any(|found| found.vendor == vendor.key() && found.home == home)
        {
            return Err(SetupFault::Answer);
        }
        self.found.insert(
            index,
            Found {
                vendor: vendor.key().to_owned(),
                home,
                evidence,
                label: None,
                settled: false,
            },
        );
        Ok(())
    }

    /// Refuse a found sign-in for `label` that another account has, by its
    /// place in this operation or by an earlier confirmation.
    fn refuse_placed(
        &self,
        index: usize,
        label: &str,
        ground: &Ground<'_>,
    ) -> Result<(), SetupFault> {
        let Found {
            vendor, evidence, ..
        } = &self.found[index];
        let placed = self.found.iter().filter(|found| {
            found.vendor == *vendor && found.evidence == *evidence && found.settled
        });
        let confirmed = self
            .labels
            .iter()
            .filter(|other| (ground.authorized)(other, vendor).as_ref() == Some(evidence));
        placed
            .filter_map(|found| found.label.as_ref())
            .chain(confirmed)
            .find(|other| *other != label)
            .map_or(Ok(()), |other| {
                Err(SetupFault::Duplicate {
                    label: other.clone(),
                })
            })
    }

    fn place(&mut self, index: usize, given: &str, ground: &Ground<'_>) -> Result<(), SetupFault> {
        let key = self.found[index].vendor.clone();
        if let Some(directory) = given.strip_prefix(DIRECTORY) {
            let vendor = ground.vendor(&key).ok_or(SetupFault::Answer)?;
            // Asked next, before the one the operator looked past.
            return self.name(index, vendor, directory, ground);
        }
        if given != LEAVE {
            if !self.open_labels(&key).contains(&given) {
                return Err(SetupFault::Answer);
            }
            // A configured account keeps its user, whatever directory is named.
            let before = (ground.authorized)(given, &key);
            if before.is_some_and(|before| before != self.found[index].evidence) {
                return Err(SetupFault::AnotherIdentity);
            }
            self.refuse_placed(index, given, ground)?;
            self.found[index].label = Some(given.to_owned());
        }
        self.found[index].settled = true;
        Ok(())
    }

    /// Make the logins of what was chosen: a placed one is kept, any other is
    /// to be made.
    fn planned(&mut self, ground: &Ground<'_>) -> Stage {
        let mut logins = Vec::new();
        for label in &self.labels {
            let Some(chosen) = self.choice.get(label) else {
                continue;
            };
            for vendor in ground
                .vendors
                .iter()
                .filter(|vendor| chosen.contains(vendor.key()))
            {
                let key = vendor.key();
                let kept = self
                    .found
                    .iter()
                    .find(|found| found.vendor == key && found.label.as_ref() == Some(label));
                logins.push(Login {
                    label: label.clone(),
                    vendor: key.to_owned(),
                    home: kept
                        .map_or_else(|| (ground.new_home)(label, key), |kept| kept.home.clone()),
                    enters: kept.is_none(),
                    named: (ground.configured)(label, key),
                    own: kept.is_some() || (ground.configured)(label, key),
                    taken: None,
                    // An account that has a login keeps its user, also when
                    // no identity was confirmed for it so far.
                    authorized: (ground.authorized)(label, key).or_else(|| {
                        kept.filter(|_| (ground.configured)(label, key))
                            .map(|kept| kept.evidence.clone())
                    }),
                    state: kept.map_or(LoginState::Pending, |kept| LoginState::Confirmed {
                        evidence: kept.evidence.clone(),
                    }),
                });
            }
        }
        self.logins = logins;
        Stage::Start
    }

    fn next_login(&self) -> Stage {
        self.logins
            .iter()
            .position(|login| login.state == LoginState::Pending)
            .map_or(Stage::Apply, |login| Stage::Enter { login })
    }

    /// `n of m` for a login among those the operation makes.
    fn progress(&self, login: usize) -> (usize, usize) {
        let made = |logins: &[Login]| logins.iter().filter(|login| login.enters).count();
        (made(&self.logins[..=login]), made(&self.logins))
    }

    /// What may be done next. `identity` gives the display of a found sign-in
    /// or of an entered login, by its vendor and home.
    #[must_use]
    pub fn next(
        &self,
        ground: &Ground<'_>,
        identity: &dyn Fn(&str, &Path) -> Option<String>,
    ) -> Next {
        let choice = |answer: &str, label: &str| Choice {
            answer: answer.to_owned(),
            label: label.to_owned(),
        };
        let ask = |id: &str, text: String, choices: Vec<Choice>, directory: bool| Next::Ask {
            questions: vec![Question {
                id: id.to_owned(),
                text,
                multiple: false,
                choices,
                directory,
            }],
        };
        let shown = |vendor: &str, home: &Path| {
            identity(vendor, home).unwrap_or_else(|| "an identity that can't be shown".to_owned())
        };
        match self.stage {
            Stage::Choose { page } => {
                let questions = self.matrix(ground).into_iter();
                Next::Ask {
                    questions: questions
                        .skip(page * QUESTIONS)
                        .take(QUESTIONS)
                        .map(|(_, question)| question)
                        .collect(),
                }
            }
            Stage::Offer => Next::Ask {
                questions: self.offer(ground),
            },
            Stage::Disclose => ask(
                "disclose",
                "The next questions show the names or addresses of your sign-ins, and this session will read them. Go on here, or in a terminal, where no session reads them?".to_owned(),
                vec![
                    choice(HERE, "Go on here"),
                    choice(TERMINAL, "Use a terminal"),
                    choice(CANCEL, "Cancel"),
                ],
                false,
            ),
            Stage::Place { found, page } => {
                let choices = self.place_choices(found, page);
                let found = &self.found[found];
                ask(
                    "place",
                    format!(
                        "Which account does this existing sign-in belong to? {}: {}",
                        ground.name(&found.vendor),
                        shown(&found.vendor, &found.home)
                    ),
                    choices,
                    true,
                )
            }
            Stage::Look { vendor } => ask(
                "directory",
                format!(
                    "larch found no {name} sign-in to offer you. Sign in to {name} anew, or name the directory of one you have?",
                    name = ground
                        .vendors
                        .get(vendor)
                        .map_or("this vendor", |vendor| vendor.display_name())
                ),
                vec![choice(YES, "Sign in anew"), choice(CANCEL, "Cancel")],
                true,
            ),
            Stage::Start => ask(
                "start",
                self.summary(ground),
                vec![choice(YES, "Yes"), choice(CANCEL, "Cancel")],
                false,
            ),
            Stage::Enter { login } => Next::Login {
                instruction: self.instruction(login, ground),
            },
            Stage::Confirm { login } => {
                let entry = &self.logins[login];
                ask(
                    "identity",
                    format!(
                        "{} {}: {}. Is this the right account?",
                        shown_label(&entry.label),
                        ground.name(&entry.vendor),
                        shown(&entry.vendor, &entry.home)
                    ),
                    vec![
                        choice(YES, "Yes"),
                        choice(AGAIN, "Try again"),
                        choice(CANCEL, "Cancel"),
                    ],
                    false,
                )
            }
            Stage::Apply => Next::Apply,
            Stage::Done | Stage::Cancelled => Next::Nothing,
        }
    }

    fn place_choices(&self, found: usize, page: usize) -> Vec<Choice> {
        let choice = |answer: &str, label: &str| Choice {
            answer: answer.to_owned(),
            label: label.to_owned(),
        };
        let pages = self.placing(found);
        let mut choices: Vec<Choice> = pages
            .get(page)
            .into_iter()
            .flatten()
            .map(|label| choice(label, shown_label(label)))
            .collect();
        if pages.len() > 1 {
            choices.push(choice(MORE, "Another account"));
        }
        choices.push(choice(LEAVE, "Leave it alone"));
        choices
    }

    /// What the operator does at `login`.
    fn instruction(&self, login: usize, ground: &Ground<'_>) -> String {
        let (position, total) = self.progress(login);
        let entry = &self.logins[login];
        let told = ground
            .vendor(&entry.vendor)
            .and_then(|vendor| vendor.sign_in().instruction);
        let how = told.map_or_else(
            || " in the private browser window.".to_owned(),
            |told| format!(". {told}"),
        );
        format!(
            "{position} of {total}. Sign in to {} {}{how} Return here when you have finished.",
            shown_label(&entry.label),
            ground.name(&entry.vendor)
        )
    }

    /// The questions which of the logins are to be repaired. A single one is
    /// taken or left, and more are chosen from in groups.
    fn offer(&self, ground: &Ground<'_>) -> Vec<Question> {
        let name = |login: &Login| {
            format!(
                "{} {}",
                shown_label(&login.label),
                ground.name(&login.vendor)
            )
        };
        let choice = |answer: String, label: String| Choice { answer, label };
        if let [login] = &self.logins[..] {
            return vec![Question {
                id: "repair".to_owned(),
                text: format!("Repair the {} sign-in now?", name(login)),
                multiple: false,
                choices: vec![
                    choice(login_answer(login), "Sign in again".to_owned()),
                    choice(LEAVE.to_owned(), "Not now".to_owned()),
                ],
                directory: false,
            }];
        }
        let groups = groups(&self.logins).into_iter().enumerate();
        groups
            .map(|(group, logins)| Question {
                id: numbered("repair", group),
                text: "Which of these sign-ins should be repaired now?".to_owned(),
                multiple: true,
                choices: logins
                    .iter()
                    .map(|login| choice(login_answer(login), name(login)))
                    .collect(),
                directory: false,
            })
            .collect()
    }

    /// The questions which labels have which vendor, each with the vendor's
    /// key. The vendor larch runs under comes first.
    fn matrix<'a>(&self, ground: &Ground<'a>) -> Vec<(&'a str, Question)> {
        let mut vendors = ground.vendors.to_vec();
        vendors.sort_by_key(|vendor| vendor.role() != AccountRole::Host);
        let mut questions = Vec::new();
        for vendor in vendors {
            for (group, labels) in groups(&self.labels).into_iter().enumerate() {
                let question = Question {
                    id: numbered(vendor.key(), group),
                    text: format!("Which {} accounts do you use?", vendor.display_name()),
                    multiple: true,
                    choices: labels
                        .iter()
                        .map(|label| Choice {
                            answer: label.clone(),
                            label: shown_label(label).to_owned(),
                        })
                        .collect(),
                    directory: false,
                };
                questions.push((vendor.key(), question));
            }
        }
        questions
    }

    /// What starting does, in the words of the start question.
    fn summary(&self, ground: &Ground<'_>) -> String {
        let named = |of: &dyn Fn(&Login) -> bool| {
            let names: Vec<String> = self
                .logins
                .iter()
                .filter(|login| of(login))
                .map(|login| {
                    format!(
                        "{} {}",
                        shown_label(&login.label),
                        ground.name(&login.vendor)
                    )
                })
                .collect();
            if names.is_empty() {
                "nothing".to_owned()
            } else {
                names.join(", ")
            }
        };
        let list = |enters: bool| named(&|login| login.enters == enters);
        if self.purpose == Purpose::Remove {
            return format!(
                "Remove this account from larch? {}. Its directories and sign-ins stay, and so does larch's installation.",
                list(false)
            );
        }
        let made = self.logins.iter().filter(|login| login.enters).count();
        let again = |login: &Login| login.enters && login.named;
        let again = if self.logins.iter().any(again) {
            format!(
                " Signed in to anew in the account's own directory: {}. That replaces the sign-in there at once, before you confirm the new one.",
                named(&again)
            )
        } else {
            String::new()
        };
        format!(
            "Start setup? Kept as it is: {}. To sign in: {}. Browser sign-ins: {made}.{again} larch then writes its account settings and a claude-<label> command for each account.",
            list(false),
            list(true)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account_vendors;
    use std::path::Path;

    fn setup(interface: Interface, found: Vec<Found>) -> Setup {
        let labels = OFFERED_LABELS.map(|(label, _)| label.to_owned()).into();
        Setup::new("op".to_owned(), interface, String::new(), labels, found)
    }

    fn found(vendor: &str, evidence: &str) -> Found {
        Found {
            vendor: vendor.to_owned(),
            home: PathBuf::from(format!("/u/.{vendor}")),
            evidence: evidence.to_owned(),
            label: None,
            settled: false,
        }
    }

    fn given(pairs: &[(&str, &[&str])]) -> Answers {
        pairs
            .iter()
            .map(|(id, answers)| {
                let answers = answers.iter().map(|answer| (*answer).to_owned()).collect();
                ((*id).to_owned(), answers)
            })
            .collect()
    }

    fn run_ground<T>(
        authorized: &dyn Fn(&str, &str) -> Option<String>,
        configured: &dyn Fn(&str, &str) -> bool,
        run: impl FnOnce(&Ground<'_>) -> T,
    ) -> T {
        run(&Ground {
            vendors: &account_vendors(),
            new_home: &|label, key| PathBuf::from(format!("/u/new/{label}/{key}")),
            authorized,
            configured,
            inspect: &|_, directory| {
                Some((PathBuf::from(directory), format!("evidence of {directory}")))
            },
        })
    }

    fn with_ground<T>(run: impl FnOnce(&Ground<'_>) -> T) -> T {
        run_ground(&|_, _| None, &|_, _| false, run)
    }

    const TWO_CLAUDE: &[(&str, &[&str])] = &[
        ("claude", &["private", "corporate"]),
        ("codex", &["corporate"]),
        ("cursor", &[]),
    ];

    #[test]
    fn a_mixed_choice_signs_in_only_what_is_missing() {
        with_ground(|ground| {
            let start = setup(
                Interface::Session,
                vec![found("claude", "me"), found("cursor", "me")],
            );
            let chosen = start.answer(&given(TWO_CLAUDE), ground).expect("chosen");
            assert_eq!(
                chosen.stage,
                Stage::Disclose,
                "before any identity is shown"
            );
            let here = chosen
                .answer(&given(&[("disclose", &[HERE])]), ground)
                .expect("here");
            assert_eq!(here.stage, Stage::Place { found: 0, page: 0 });
            let placed = here
                .answer(&given(&[("place", &["private"])]), ground)
                .expect("placed");
            // No label chose Cursor, so its sign-in is not asked about.
            assert_eq!(placed.stage, Stage::Start);
            let Next::Ask { questions } = placed.next(ground, &|_, _| None) else {
                panic!("a question");
            };
            assert!(
                questions[0].text.contains("Kept as it is: Private Claude."),
                "{questions:?}"
            );
            assert!(
                questions[0].text.contains("Browser sign-ins: 2"),
                "{questions:?}"
            );

            let mut now = placed
                .answer(&given(&[("start", &[YES])]), ground)
                .expect("started");
            for (place, who) in [
                "1 of 2. Sign in to Corporate Claude",
                "2 of 2. Sign in to Corporate Codex",
            ]
            .into_iter()
            .zip(["work", "work"])
            {
                let Next::Login { instruction } = now.next(ground, &|_, _| None) else {
                    panic!("a login");
                };
                assert!(instruction.starts_with(place), "{instruction}");
                assert!(instruction.contains("in the private browser window. Return here"));
                now = now.entered(who).expect("entered");
                now = now
                    .answer(&given(&[("identity", &[YES])]), ground)
                    .expect("confirmed");
            }
            assert_eq!(now.stage, Stage::Apply);
            assert!(!now.logins.iter().any(|login| login.vendor == "cursor"));
            assert_eq!(
                now.logins[0].home,
                Path::new("/u/.claude"),
                "adopted in place"
            );
        });
    }

    #[test]
    fn a_rejected_or_cancelled_login_is_not_confirmed() {
        with_ground(|ground| {
            let start = setup(Interface::Session, Vec::new());
            let chosen = start
                .answer(&given(&[("claude", &["private"])]), ground)
                .expect("chosen")
                .answer(&given(&[("disclose", &[HERE])]), ground)
                .expect("here");
            let entering = chosen
                .answer(&given(&[("start", &[YES])]), ground)
                .expect("started");
            let entered = entering.entered("someone").expect("entered");
            let again = entered
                .answer(&given(&[("identity", &[AGAIN])]), ground)
                .expect("again");
            assert_eq!(again.stage, entering.stage);
            // The same user once more is another sign-in to confirm: an
            // answer that was meant for the first one doesn't count.
            let second = again.entered("someone").expect("entered");
            assert_eq!(second.logins, entered.logins);
            assert_ne!(again.revision(""), entering.revision(""));
            assert_ne!(second.revision(""), entered.revision(""));
            let cancelled = entered
                .answer(&given(&[("identity", &[CANCEL])]), ground)
                .expect("cancel");
            assert_eq!(cancelled.stage, Stage::Cancelled);
            assert_eq!(cancelled.logins[0].state, LoginState::Pending);
            assert!(
                entering
                    .answer(&given(&[("identity", &[YES])]), ground)
                    .is_err()
            );
            assert_ne!(entered.revision(""), entering.revision(""));
            assert_ne!(entered.revision(""), entered.revision("changed"));
        });
    }

    #[test]
    fn a_repair_and_a_second_label_keep_identities_apart() {
        let login = |label: &str, authorized: Option<&str>, state| Login {
            label: label.to_owned(),
            vendor: "codex".to_owned(),
            home: PathBuf::from(format!("/u/{label}")),
            enters: authorized.is_some(),
            named: true,
            own: true,
            taken: None,
            authorized: authorized.map(str::to_owned),
            state,
        };
        let mut repair = setup(Interface::Session, Vec::new());
        repair.purpose = Purpose::Repair;
        repair.logins = vec![
            login("private", Some("me"), LoginState::Pending),
            login(
                "corporate",
                None,
                LoginState::Confirmed {
                    evidence: "work".to_owned(),
                },
            ),
        ];
        repair.stage = Stage::Enter { login: 0 };
        assert_eq!(repair.entered("other"), Err(SetupFault::AnotherIdentity));
        assert!(repair.entered("me").is_ok());
        repair.logins[0].authorized = None;
        assert!(matches!(
            repair.entered("work"),
            Err(SetupFault::Duplicate { .. })
        ));
    }

    #[test]
    fn refuses_what_is_no_answer() {
        with_ground(|ground| {
            let start = setup(Interface::Session, vec![found("codex", "me")]);
            let refuse =
                |answers: &[(&str, &[&str])]| start.answer(&given(answers), ground).unwrap_err();
            assert_eq!(refuse(&[]), SetupFault::Nothing);
            assert_eq!(refuse(&[("claude", &["other"])]), SetupFault::Answer);
            assert_eq!(refuse(&[("start", &[YES])]), SetupFault::Answer);
            assert!(matches!(
                refuse(&[("codex", &["private"])]),
                SetupFault::HostMissing { .. }
            ));
        });
    }

    #[test]
    fn another_directory_is_asked_about_next() {
        with_ground(|ground| {
            let start = setup(Interface::Terminal, vec![found("claude", "me")]);
            let placing = start
                .answer(&given(&[("claude", &["private"])]), ground)
                .expect("chosen");
            let named = placing
                .answer(&given(&[("place", &["dir:/u/other"])]), ground)
                .expect("named");
            assert_eq!(named.stage, Stage::Place { found: 0, page: 0 });
            let placed = named
                .answer(&given(&[("place", &["private"])]), ground)
                .expect("placed");
            assert_eq!(placed.stage, Stage::Start, "the label has its login");
            assert_eq!(placed.logins[0].home, Path::new("/u/other"));
        });
    }

    #[test]
    fn a_repair_is_offered_and_discloses_before_it_shows_anyone() {
        let login = |vendor: &str| Login {
            label: "private".to_owned(),
            vendor: vendor.to_owned(),
            home: PathBuf::from("/u/one"),
            enters: true,
            named: true,
            own: true,
            taken: None,
            authorized: Some("me".to_owned()),
            state: LoginState::Pending,
        };
        with_ground(|ground| {
            let offer = Setup::of_logins(
                "op".to_owned(),
                Interface::Session,
                String::new(),
                Purpose::Repair,
                vec![login("claude"), login("codex")],
                true,
            );
            assert!(
                offer
                    .answer(&given(&[("repair", &["private/x"])]), ground)
                    .is_err()
            );
            let none = offer.answer(&given(&[("repair", &[])]), ground);
            assert_eq!(none.expect("none").stage, Stage::Cancelled);
            let chosen = offer
                .answer(&given(&[("repair", &["private/codex"])]), ground)
                .expect("chosen");
            assert_eq!((chosen.stage, chosen.logins.len()), (Stage::Disclose, 1));
            let here = chosen
                .answer(&given(&[("disclose", &[HERE])]), ground)
                .expect("here");
            assert_eq!(here.stage, Stage::Start);
        });
    }

    #[test]
    fn a_login_that_changed_after_its_confirmation_is_made_again() {
        let confirmed = Login {
            label: "private".to_owned(),
            vendor: "codex".to_owned(),
            home: PathBuf::from("/u/one"),
            enters: false,
            named: false,
            own: true,
            taken: None,
            authorized: None,
            state: LoginState::Confirmed {
                evidence: "me".to_owned(),
            },
        };
        let mut apply = setup(Interface::Terminal, Vec::new());
        apply.logins = vec![confirmed];
        apply.stage = Stage::Apply;
        assert_eq!(apply.rechecked(&[Some("me".to_owned())]), apply);
        let again = apply.rechecked(&[Some("other".to_owned())]);
        assert_eq!(again.stage, Stage::Enter { login: 0 });
        assert_ne!(again.attempt, apply.attempt);
        // A session that showed no identity so far asks before it does.
        apply.interface = Interface::Session;
        apply.started = true;
        let asking = apply.rechecked(&[None]);
        assert_eq!(asking.stage, Stage::Disclose);
        with_ground(|ground| {
            for (answer, interface) in [(HERE, Interface::Session), (TERMINAL, Interface::Terminal)]
            {
                let on = asking
                    .answer(&given(&[("disclose", &[answer])]), ground)
                    .expect("disclosed");
                assert_eq!(
                    (on.stage, on.interface),
                    (Stage::Enter { login: 0 }, interface)
                );
            }
        });
    }

    #[test]
    fn a_terminal_never_asks_what_a_session_may_read() {
        with_ground(|ground| {
            let start = setup(Interface::Session, vec![found("claude", "me")]);
            let asking = start
                .answer(&given(&[("claude", &["private"])]), ground)
                .expect("chosen");
            assert_eq!(asking.stage, Stage::Disclose);
            let answered = asking
                .answer(&given(&[("disclose", &[TERMINAL])]), ground)
                .expect("terminal");
            assert_eq!(answered.stage, Stage::Place { found: 0, page: 0 });
            assert_eq!(asking.in_terminal(ground), answered);
        });
    }

    #[test]
    fn a_kept_account_stays_its_users() {
        let mut configured = found("claude", "me");
        configured.label = Some("private".to_owned());
        configured.settled = true;
        run_ground(&|_, _| None, &|label, _| label == "private", |ground| {
            let start = setup(Interface::Terminal, vec![configured.clone()]);
            let ready = start
                .answer(&given(&[("claude", &["private"])]), ground)
                .expect("chosen")
                .answer(&given(&[("start", &[YES])]), ground)
                .expect("started");
            assert_eq!(ready.stage, Stage::Apply);
            let again = ready.rechecked(&[Some("other".to_owned())]);
            assert_eq!(again.entered("other"), Err(SetupFault::AnotherIdentity));
            assert!(again.entered("me").is_ok());
        });
    }

    #[test]
    fn one_identity_goes_under_one_account() {
        let mut second = found("claude", "me");
        second.home = PathBuf::from("/u/second");
        let start = setup(Interface::Terminal, vec![found("claude", "me"), second]);
        let chosen: &[(&str, &[&str])] = &[("claude", &["private", "corporate"])];
        let refused = Err(SetupFault::Duplicate {
            label: "private".to_owned(),
        });
        with_ground(|ground| {
            let placed = start
                .answer(&given(chosen), ground)
                .and_then(|next| next.answer(&given(&[("place", &["private"])]), ground))
                .expect("placed");
            let other = placed.answer(&given(&[("place", &["corporate"])]), ground);
            assert_eq!(other, refused);
            let left = placed.answer(&given(&[("place", &[LEAVE])]), ground);
            assert_eq!(left.expect("left").stage, Stage::Start);
        });
        let confirmed = |label: &str, _: &str| (label == "private").then(|| "me".to_owned());
        run_ground(&confirmed, &|_, _| false, |ground| {
            let placing = start.answer(&given(chosen), ground).expect("chosen");
            let other = placing.answer(&given(&[("place", &["corporate"])]), ground);
            assert_eq!(other, refused);
        });
    }

    #[test]
    fn what_was_asked_about_is_what_is_there() {
        with_ground(|ground| {
            let start = setup(Interface::Terminal, vec![found("claude", "me")]);
            let placing = start
                .answer(&given(&[("claude", &["private"])]), ground)
                .expect("chosen");
            assert_eq!(
                placing.asked(),
                Some(("claude", Path::new("/u/.claude"), "me"))
            );
            let other = placing.refaced(Some("other"), ground);
            assert_eq!(other.stage, placing.stage);
            assert_eq!(other.asked().expect("asked").2, "other");
            let gone = placing.refaced(None, ground);
            assert_eq!(gone.stage, Stage::Start);
            assert!(gone.logins[0].enters);
            let entering = gone.answer(&given(&[("start", &[YES])]), ground);
            let entered = entering.expect("started").entered("me").expect("entered");
            for seen in [None, Some("other")] {
                let back = entered.refaced(seen, ground);
                assert_eq!(back.stage, Stage::Enter { login: 0 });
                assert_eq!(back.logins[0].state, LoginState::Pending);
            }
        });
    }

    #[test]
    fn a_terminal_offers_to_name_a_directory_it_did_not_find() {
        with_ground(|ground| {
            let start = setup(Interface::Terminal, Vec::new());
            let looking = start
                .answer(&given(&[("claude", &["private"])]), ground)
                .expect("chosen");
            assert!(matches!(looking.stage, Stage::Look { .. }));
            let anew = looking.answer(&given(&[("directory", &[YES])]), ground);
            assert_eq!(anew.expect("anew").stage, Stage::Start);
            let named = looking
                .answer(&given(&[("directory", &["dir:/u/mine"])]), ground)
                .expect("named");
            assert_eq!(named.asked().expect("asked").1, Path::new("/u/mine"));
            let placed = named
                .answer(&given(&[("place", &["private"])]), ground)
                .expect("placed");
            assert_eq!(
                (placed.stage, placed.logins[0].enters),
                (Stage::Start, false)
            );
        });
    }

    /// Every question of `next` can be shown by the narrowest control.
    fn is_askable(next: &Next) -> Vec<Question> {
        let Next::Ask { questions } = next else {
            panic!("a question: {next:?}");
        };
        assert!((1..=QUESTIONS).contains(&questions.len()), "{questions:?}");
        for question in questions {
            assert!(
                (2..=CHOICES).contains(&question.choices.len()),
                "{question:?}"
            );
        }
        questions.clone()
    }

    #[test]
    fn no_question_is_wider_than_its_control() {
        let labels: Vec<String> = (0..20).map(|number| format!("label-{number}")).collect();
        let login = |label: &String, vendor: &str| Login {
            label: label.clone(),
            vendor: vendor.to_owned(),
            home: PathBuf::from("/u/one"),
            enters: true,
            named: true,
            own: true,
            taken: None,
            authorized: None,
            state: LoginState::Pending,
        };
        with_ground(|ground| {
            for count in 1..=OFFER_LIMIT {
                let logins: Vec<Login> = labels[..count]
                    .iter()
                    .map(|label| login(label, "codex"))
                    .collect();
                let offer = Setup::of_logins(
                    "op".to_owned(),
                    Interface::Terminal,
                    String::new(),
                    Purpose::Repair,
                    logins.clone(),
                    true,
                );
                let questions = is_askable(&offer.next(ground, &|_, _| None));
                let answers: Answers = questions
                    .iter()
                    .map(|question| {
                        let choices = question.choices.iter();
                        let wanted = choices.filter(|choice| choice.answer != LEAVE);
                        (
                            question.id.clone(),
                            wanted.map(|choice| choice.answer.clone()).collect(),
                        )
                    })
                    .collect();
                assert_eq!(
                    offer.answer(&answers, ground).expect("chosen").logins,
                    logins
                );
                if count == 1 {
                    let left = offer.answer(&given(&[("repair", &[LEAVE])]), ground);
                    assert_eq!(left.expect("left").stage, Stage::Cancelled);
                }
            }
            for count in 2..=labels.len() {
                let mut now = setup(Interface::Terminal, vec![found("claude", "me")]);
                now.labels = labels[..count].to_vec();
                // Every account of every vendor, and none of them lost.
                while matches!(now.stage, Stage::Choose { .. }) {
                    let questions = is_askable(&now.next(ground, &|_, _| None));
                    let all = |question: &Question| {
                        question
                            .choices
                            .iter()
                            .map(|choice| choice.answer.clone())
                            .collect()
                    };
                    let answers = questions
                        .iter()
                        .map(|one| (one.id.clone(), all(one)))
                        .collect();
                    now = now.answer(&answers, ground).expect("chosen");
                }
                assert_eq!(now.choice.len(), count);
                assert!(now.choice.values().all(|vendors| vendors.len() == 3));
                // The last account is there to be chosen.
                let last = labels[count - 1].as_str();
                for _ in 0..count {
                    let questions = is_askable(&now.next(ground, &|_, _| None));
                    if questions[0]
                        .choices
                        .iter()
                        .any(|choice| choice.answer == last)
                    {
                        break;
                    }
                    now = now
                        .answer(&given(&[("place", &[MORE])]), ground)
                        .expect("more");
                }
                let placed = now
                    .answer(&given(&[("place", &[last])]), ground)
                    .expect("placed");
                assert_eq!(placed.found[0].label.as_deref(), Some(last));
            }
        });
    }
}
