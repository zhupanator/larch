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

impl Setup {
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
                next.stage = if next.unplaced(0).is_none() {
                    next.planned(ground)
                } else if self.interface == Interface::Session {
                    Stage::Disclose
                } else {
                    next.place_from(0, ground)
                };
            }
            Stage::Disclose => match one(answers, "disclose")? {
                HERE => next.stage = next.place_from(0, ground),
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
                    authorized: None,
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
#[path = "setup_tests.rs"]
mod tests;
