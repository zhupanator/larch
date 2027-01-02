//! The form of every shared record, and its one reader.
//!
//! A record is JSON: its kind, its form's version and its body. The body names
//! the subject and round it belongs to, and whose it is where a round has
//! several of its kind. So it says in another session, on another machine or
//! in a comment which record it is. A record that is there is
//! read whole or refused by name: absent is `None`, and a record of nothing,
//! such as an inventory with no claim, says so itself.

use super::subject::{Digest, Place};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::fmt;

/// One kind of shared record.
pub trait Record: Serialize + DeserializeOwned {
    /// The word its text names it by.
    const KIND: &'static str;
    /// The version of its form. A change that an older reader would misread or
    /// refuse, a new word included, raises it.
    const VERSION: u32;
    /// What tells it from every other record of its kind, and what it is about.
    type Id: PartialEq + fmt::Display + AsRef<Place>;

    fn id(&self) -> Self::Id;

    /// What its form alone cannot say of its parts.
    ///
    /// # Errors
    /// Names the first fault.
    fn check(&self) -> Result<(), String>;
}

#[derive(Serialize)]
struct Written<'a, T> {
    record: &'a str,
    version: u32,
    body: &'a T,
}

#[derive(Deserialize)]
struct Head {
    record: String,
    version: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Whole<T> {
    #[serde(rename = "record")]
    _record: String,
    #[serde(rename = "version")]
    _version: u32,
    body: T,
}

/// Why a record that is there is not taken. Each names the record.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Fault {
    /// Cut, empty, altered or malformed.
    Unreadable { name: String, why: String },
    /// Of a form this larch does not know: a later larch wrote it, or an earlier one.
    Unknown {
        name: String,
        kind: &'static str,
        version: u32,
        /// The version that this larch knows.
        known: u32,
    },
    /// Of another kind, or another one of its kind.
    Foreign { name: String, why: String },
}

impl fmt::Display for Fault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreadable { name, why } => write!(f, "{name} can't be read: {why}"),
            Self::Unknown {
                name,
                kind,
                version,
                known,
            } => {
                let who = if version > known {
                    "a later larch wrote it"
                } else {
                    "an earlier larch wrote it, and its work goes on only with that one"
                };
                write!(
                    f,
                    "{name} is a `{kind}` record of version {version}, which this larch does not know: {who}"
                )
            }
            Self::Foreign { name, why } => write!(f, "{name} is another record: {why}"),
        }
    }
}

impl std::error::Error for Fault {}

/// The text of `record`.
///
/// # Errors
/// What [`Record::check`] refuses: no such record is ever written.
pub fn write<T: Record>(record: &T) -> Result<String, String> {
    check(record)?;
    serde_json::to_string_pretty(&Written {
        record: T::KIND,
        version: T::VERSION,
        body: record,
    })
    .map(|text| text + "\n")
    .map_err(|error| format!("a `{}` record can't be written: {error}", T::KIND))
}

/// The record `id` that `text`, the content of `name`, holds; `None` when
/// there is no text at all.
///
/// # Errors
/// A record that is there and can't be taken, by its name.
pub fn read<T: Record>(name: &str, text: Option<&str>, id: &T::Id) -> Result<Option<T>, Fault> {
    let Some(text) = text else {
        return Ok(None);
    };
    let record: T = take(name, text)?;
    let found = record.id();
    if found == *id {
        Ok(Some(record))
    } else {
        Err(Fault::Foreign {
            name: name.to_owned(),
            why: format!("{found}, not {id}"),
        })
    }
}

/// The record of the round `place` that `text`, the content of `name`, holds,
/// whichever of that round it is; `None` when there is no text at all.
///
/// # Errors
/// As [`read`].
pub fn read_at<T: Record>(
    name: &str,
    text: Option<&str>,
    place: &Place,
) -> Result<Option<T>, Fault> {
    let Some(text) = text else {
        return Ok(None);
    };
    let record: T = take(name, text)?;
    let id = record.id();
    let found = id.as_ref();
    if found == place {
        Ok(Some(record))
    } else {
        Err(Fault::Foreign {
            name: name.to_owned(),
            why: format!("of {found}, not of {place}"),
        })
    }
}

/// The record that `text`, the content of `name`, holds, whichever it is.
///
/// # Errors
/// As [`read`], but for which one it is.
pub fn take<T: Record>(name: &str, text: &str) -> Result<T, Fault> {
    let unreadable = |why: String| Fault::Unreadable {
        name: name.to_owned(),
        why,
    };
    if text.trim().is_empty() {
        return Err(unreadable("it is empty".to_owned()));
    }
    let head: Head = serde_json::from_str(text).map_err(|error| unreadable(error.to_string()))?;
    if head.record != T::KIND {
        return Err(Fault::Foreign {
            name: name.to_owned(),
            why: format!("a `{}`, not a `{}`", head.record, T::KIND),
        });
    }
    if head.version != T::VERSION {
        return Err(Fault::Unknown {
            name: name.to_owned(),
            kind: T::KIND,
            version: head.version,
            known: T::VERSION,
        });
    }
    let whole: Whole<T> =
        serde_json::from_str(text).map_err(|error| unreadable(error.to_string()))?;
    check(&whole.body).map_err(unreadable)?;
    Ok(whole.body)
}

fn check<T: Record>(record: &T) -> Result<(), String> {
    record.id().as_ref().check()?;
    record.check()
}

/// One record as another names it: by its text, so that a changed one no
/// longer answers to the name.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RecordRef {
    pub record: String,
    pub place: Place,
    pub digest: Digest,
}

impl fmt::Display for RecordRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} of {}", self.file(), self.place)
    }
}

impl RecordRef {
    /// The name of `record`, whose text is `text`.
    #[must_use]
    pub fn of<T: Record>(record: &T, text: &str) -> Self {
        Self {
            record: T::KIND.to_owned(),
            place: record.id().as_ref().clone(),
            digest: Digest::of(text),
        }
    }

    /// The file that holds the record, in the directory of its unit's others.
    #[must_use]
    pub fn file(&self) -> String {
        let digest = &self.digest.as_str()[..16];
        format!("{}-{}-{digest}.md", self.record, self.place.round)
    }

    /// Whether this names a `T` of `place`.
    #[must_use]
    pub fn is_of<T: Record>(&self, place: &Place) -> bool {
        self.names::<T>() && self.place == *place
    }

    /// Whether it names a record of kind `T`.
    #[must_use]
    pub fn names<T: Record>(&self) -> bool {
        self.record == T::KIND
    }

    /// The record it names, read from `text`, the content of `name`.
    ///
    /// # Errors
    /// Another record than the named one, a missing one included.
    pub fn resolve<T: Record>(&self, name: &str, text: Option<&str>) -> Result<T, Fault> {
        let foreign = |why: &str| Fault::Foreign {
            name: name.to_owned(),
            why: why.to_owned(),
        };
        if text.is_some_and(|text| Digest::of(text) != self.digest) {
            return Err(foreign("its text is not the one referred to"));
        }
        let text = text.ok_or_else(|| Fault::Unreadable {
            name: name.to_owned(),
            why: "it is referred to and missing".to_owned(),
        })?;
        let record: T = take(name, text)?;
        if *record.id().as_ref() == self.place {
            Ok(record)
        } else {
            Err(foreign("it is not of the place referred to"))
        }
    }
}
