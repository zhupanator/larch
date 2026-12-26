//! The one procedure that sets up, repairs, replaces and removes accounts.
//!
//! A [`Setup`] is an operation under way. It says what is next, a question or
//! a sign-in, and takes the operator's answer or a login's result. The skill
//! and the terminal both ask what it says to ask, so neither decides anything.
//! Each answer names the operation and its revision, which any change of the
//! state or of the evidence under it changes. Nothing here reads a file,
//! starts a process or knows a vendor by name.

use super::{AccountRole, AccountVendor};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    error::Error,
    fmt,
    path::PathBuf,
};

/// The version of the state file and of the result the skill reads.
pub const SETUP_SCHEMA: u32 = 1;
/// The labels a first setup offers, with the words an operator reads.
pub const OFFERED_LABELS: [(&str, &str); 2] = [("private", "Private"), ("corporate", "Corporate")];

pub const YES: &str = "yes";
pub const AGAIN: &str = "again";
pub const CANCEL: &str = "cancel";
pub const LEAVE: &str = "leave";
pub const HERE: &str = "here";
pub const TERMINAL: &str = "terminal";
/// Before a directory the operator names in place of an offered one.
pub const DIRECTORY: &str = "dir:";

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

/// One vendor's login of one entry.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Login {
    pub label: String,
    pub vendor: String,
    pub home: PathBuf,
    /// Whether this operation signs in, rather than keeping what is there.
    pub enters: bool,
    /// The identity a repair must have again.
    pub authorized: Option<String>,
    pub state: LoginState,
}

/// Where the operation stands.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case", tag = "at")]
pub enum Stage {
    Choose,
    /// Which of the logins that don't work are to be repaired.
    Offer,
    Disclose,
    Place {
        found: usize,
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
            Self::Choose
            | Self::Offer
            | Self::Disclose
            | Self::Place { .. }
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
            stage: Stage::Choose,
            document,
            labels,
            choice: BTreeMap::new(),
            found,
            logins: Vec::new(),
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
        if self.interface == Interface::Session && self.purpose != Purpose::Remove {
            Stage::Disclose
        } else {
            stage
        }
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
            }
        }
        next.stage = next.next_login();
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
            Stage::Choose => {
                next.choose(answers, ground)?;
                next.stage = next.place_from(0, ground);
                // Placing and confirming both show who is signed in.
                if next.stage != Stage::Start || next.logins.iter().any(|login| login.enters) {
                    next.stage = next.disclosed_or(next.stage);
                }
            }
            Stage::Offer => {
                let chosen = answers.get("repair").ok_or(SetupFault::Answer)?;
                let offered: Vec<String> = next.logins.iter().map(login_answer).collect();
                if answers.len() != 1 || chosen.iter().any(|answer| !offered.contains(answer)) {
                    return Err(SetupFault::Answer);
                }
                next.logins
                    .retain(|login| chosen.contains(&login_answer(login)));
                next.stage = if next.logins.is_empty() {
                    Stage::Cancelled
                } else {
                    next.disclosed_or(Stage::Start)
                };
            }
            Stage::Disclose => match one(answers, "disclose")? {
                HERE if next.purpose == Purpose::Setup => {
                    next.stage = next.place_from(0, ground);
                }
                HERE => next.stage = Stage::Start,
                TERMINAL => next.interface = Interface::Terminal,
                CANCEL => next.stage = Stage::Cancelled,
                _ => return Err(SetupFault::Answer),
            },
            Stage::Place { found } => {
                next.place(found, one(answers, "place")?, ground)?;
                next.stage = next.place_from(found, ground);
            }
            Stage::Start => match one(answers, "start")? {
                YES => next.stage = next.next_login(),
                CANCEL => next.stage = Stage::Cancelled,
                _ => return Err(SetupFault::Answer),
            },
            Stage::Confirm { login } => {
                let entry = &mut next.logins[login];
                match (one(answers, "identity")?, &entry.state) {
                    (YES, LoginState::Entered { evidence }) => {
                        entry.state = LoginState::Confirmed {
                            evidence: evidence.clone(),
                        };
                        next.stage = next.next_login();
                    }
                    (AGAIN, _) => {
                        entry.state = LoginState::Pending;
                        next.stage = Stage::Enter { login };
                    }
                    (CANCEL, _) => {
                        entry.state = LoginState::Pending;
                        next.stage = Stage::Cancelled;
                    }
                    _ => return Err(SetupFault::Answer),
                }
            }
            Stage::Enter { .. } if one(answers, "login")? == CANCEL => {
                next.stage = Stage::Cancelled;
            }
            Stage::Enter { .. } | Stage::Apply | Stage::Done | Stage::Cancelled => {
                return Err(SetupFault::Answer);
            }
        }
        Ok(next)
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

    fn choose(&mut self, answers: &Answers, ground: &Ground<'_>) -> Result<(), SetupFault> {
        let mut choice: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (key, labels) in answers {
            let vendor = ground.vendor(key).ok_or(SetupFault::Answer)?;
            for label in labels {
                if !self.labels.contains(label) {
                    return Err(SetupFault::Answer);
                }
                let vendors = choice.entry(label.clone()).or_default();
                vendors.insert(vendor.key().to_owned());
            }
        }
        if choice.is_empty() {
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
        Ok(())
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
        let unplaced = self.unplaced(from);
        unplaced.map_or_else(|| self.planned(ground), |found| Stage::Place { found })
    }

    fn place(&mut self, index: usize, given: &str, ground: &Ground<'_>) -> Result<(), SetupFault> {
        let key = self.found[index].vendor.clone();
        if let Some(directory) = given.strip_prefix(DIRECTORY) {
            let vendor = ground.vendor(&key).ok_or(SetupFault::Answer)?;
            let (home, evidence) = (ground.inspect)(vendor, directory).ok_or(SetupFault::Answer)?;
            if self
                .found
                .iter()
                .any(|found| found.vendor == key && found.home == home)
            {
                return Err(SetupFault::Answer);
            }
            // Asked next, before the one the operator looked past.
            self.found.insert(
                index,
                Found {
                    vendor: key,
                    home,
                    evidence,
                    label: None,
                    settled: false,
                },
            );
            return Ok(());
        }
        if given != LEAVE {
            if !self.open_labels(&key).contains(&given) {
                return Err(SetupFault::Answer);
            }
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
                    authorized: if kept.is_none() {
                        (ground.authorized)(label, key)
                    } else {
                        None
                    },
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
        identity: &dyn Fn(&str, &std::path::Path) -> Option<String>,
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
        let shown = |vendor: &str, home: &std::path::Path| {
            identity(vendor, home).unwrap_or_else(|| "an identity that can't be shown".to_owned())
        };
        match self.stage {
            Stage::Choose => Next::Ask {
                questions: self.matrix(ground),
            },
            Stage::Offer => Next::Ask {
                questions: vec![self.offer(ground)],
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
            Stage::Place { found } => {
                let found = &self.found[found];
                let mut choices: Vec<Choice> = self
                    .open_labels(&found.vendor)
                    .into_iter()
                    .map(|label| choice(label, shown_label(label)))
                    .collect();
                choices.push(choice(LEAVE, "Leave it alone"));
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
            Stage::Start => ask(
                "start",
                self.summary(ground),
                vec![choice(YES, "Yes"), choice(CANCEL, "Cancel")],
                false,
            ),
            Stage::Enter { login } => {
                let (position, total) = self.progress(login);
                let entry = &self.logins[login];
                Next::Login {
                    instruction: format!(
                        "{position} of {total}. Sign in to {} {} in the private browser window. Return here when you have finished.",
                        shown_label(&entry.label),
                        ground.name(&entry.vendor)
                    ),
                }
            }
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

    /// The question which of the logins are to be repaired.
    fn offer(&self, ground: &Ground<'_>) -> Question {
        let choices = self.logins.iter().map(|login| Choice {
            answer: login_answer(login),
            label: format!(
                "{} {}",
                shown_label(&login.label),
                ground.name(&login.vendor)
            ),
        });
        Question {
            id: "repair".to_owned(),
            text: "Which of these sign-ins should be repaired now?".to_owned(),
            multiple: true,
            choices: choices.collect(),
            directory: false,
        }
    }

    /// One question per vendor: which labels have it.
    fn matrix(&self, ground: &Ground<'_>) -> Vec<Question> {
        let choices: Vec<Choice> = self
            .labels
            .iter()
            .map(|label| Choice {
                answer: label.clone(),
                label: shown_label(label).to_owned(),
            })
            .collect();
        ground
            .vendors
            .iter()
            .map(|vendor| Question {
                id: vendor.key().to_owned(),
                text: format!("Which {} accounts do you use?", vendor.display_name()),
                multiple: true,
                choices: choices.clone(),
                directory: false,
            })
            .collect()
    }

    /// What starting does, in the words of the start question.
    fn summary(&self, ground: &Ground<'_>) -> String {
        let list = |enters: bool| {
            let names: Vec<String> = self
                .logins
                .iter()
                .filter(|login| login.enters == enters)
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
        if self.purpose == Purpose::Remove {
            return format!(
                "Remove this account from larch? {}. Its directories and sign-ins stay, and so does larch's installation.",
                list(false)
            );
        }
        let made = self.logins.iter().filter(|login| login.enters).count();
        format!(
            "Start setup? Kept as it is: {}. To sign in: {}. Browser sign-ins: {made}. larch then writes its account settings and a claude-<label> command for each account.",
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
        Setup {
            schema: SETUP_SCHEMA,
            id: "op".to_owned(),
            purpose: Purpose::Setup,
            interface,
            stage: Stage::Choose,
            document: String::new(),
            labels: OFFERED_LABELS.map(|(label, _)| label.to_owned()).into(),
            choice: BTreeMap::new(),
            found,
            logins: Vec::new(),
        }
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

    fn with_ground<T>(run: impl FnOnce(&Ground<'_>) -> T) -> T {
        run(&Ground {
            vendors: &account_vendors(),
            new_home: &|label, key| PathBuf::from(format!("/u/new/{label}/{key}")),
            authorized: &|_, _| None,
            inspect: &|_, directory| {
                Some((PathBuf::from(directory), format!("evidence of {directory}")))
            },
        })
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
            assert_eq!(here.stage, Stage::Place { found: 0 });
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
            let start = setup(Interface::Terminal, Vec::new());
            let chosen = start
                .answer(&given(&[("claude", &["private"])]), ground)
                .expect("chosen");
            let entering = chosen
                .answer(&given(&[("start", &[YES])]), ground)
                .expect("started");
            let entered = entering.entered("someone").expect("entered");
            let again = entered
                .answer(&given(&[("identity", &[AGAIN])]), ground)
                .expect("again");
            assert_eq!(again, entering);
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
            assert_eq!(named.stage, Stage::Place { found: 0 });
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
    }
}
