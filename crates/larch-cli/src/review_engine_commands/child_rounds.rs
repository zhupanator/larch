//! A child's review on disk (#9556): each round's records in a directory of its
//! own, so that a new owner or session finds the same next operation.
//!
//! What a round needs next, and whether there may be another one, is
//! [`History::next`]'s to say. Nobody gives a round's number.

use super::{
    driving::{load, save, text},
    keeping::REVIEWS,
    repair_check::{equivalent, moved_files},
    settling::{CLAIMS, CONTESTED, SETTLED_ANEW, SETTLEMENT, SORTED},
};
use crate::{
    implement_epic_commands::{
        evidence_gate::{hold_to_answers, hold_to_failure},
        review_cli::ReviewClone,
    },
    run_and_debug_commands::review::held_in_turn,
};
use larch_core::{
    GitPath, ObjectId, RepositoryRead as _, Revision as GitRevision,
    review_engine::{
        checked::{Checked, Dispute},
        claims::Inventory,
        evidence::unit_name,
        gate::Agreed,
        left::{Change, Gaps, Touched},
        material::Origin,
        posted::{Posted, bundle_comments, public},
        record::{RecordRef, read_at, write},
        remainder::file_name,
        repairs::{Push, Repairs},
        rounds::{History, LAST_SEARCH, Round},
        settled::{Contested, Item, Settled},
        subject::{Commit, Digest, Place, Revision, Severity},
    },
};
use std::{
    collections::BTreeSet,
    fmt::Write as _,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

const CHECKED: &str = "checked.json";
/// What the owner disputes of it, and the check as it stands after that.
pub(super) const DISPUTE: &str = "dispute.json";
pub(super) const RECHECKED: &str = "checked-2.json";
pub(super) const GAPS: &str = "gaps.json";

/// The records of a child's review.
pub struct Child {
    first: Place,
    rounds: Vec<Round>,
}

/// How the directory of a round begins; its number follows.
const ROUND: &str = "review-";

/// The directory of round `round` in `dir`, which holds a child's review.
#[must_use]
pub fn folder(dir: &Path, round: u8) -> PathBuf {
    dir.join(format!("{ROUND}{round}"))
}

/// The directory of each round in `dir`.
///
/// # Errors
/// They can't be read.
pub fn folders(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let rounds = numbered(dir, ROUND, "")?;
    Ok((rounds.iter())
        .map(|round| dir.join(format!("{ROUND}{round}")))
        .collect())
}

fn repairs_file(number: usize) -> String {
    format!("repairs-{number}.json")
}

impl Child {
    /// Read the review that begins at `first`, whose rounds are in `dir`. None
    /// is there before its first round.
    ///
    /// # Errors
    /// A round or a push that is missing among the others, and a record that
    /// can't be read or is another round's.
    pub fn load(dir: &Path, first: &Place) -> Result<Self, String> {
        let mut child = Self {
            first: first.clone(),
            rounds: Vec::new(),
        };
        let mut begun = numbered(dir, ROUND, "")?;
        begun.sort_unstable();
        for (round, found) in (1..).zip(begun) {
            if usize::from(round) != found {
                return Err(format!(
                    "{}: round {round} is missing before round {found}",
                    dir.display()
                ));
            }
            let place = Place {
                round,
                ..first.clone()
            };
            let before: Vec<Inventory> = (child.rounds.iter())
                .filter_map(Round::as_settled)
                .collect();
            let of = Self::round(&folder(dir, round), &place, &before)?;
            child.rounds.push(of);
        }
        Ok(child)
    }

    fn round(dir: &Path, place: &Place, before: &[Inventory]) -> Result<Round, String> {
        let checked = kept::<Checked>(dir, CHECKED, place)?;
        // Without a claim of a check alone there is nothing to settle, and no file of it.
        let alone = checked.as_ref().filter(|_| place.round > LAST_SEARCH);
        let claims = match load::<Inventory>(dir, SORTED, place)? {
            Some(sorted) => Some(sorted),
            None => match load::<Inventory>(dir, CLAIMS, place)? {
                Some(claims) => Some(claims),
                None => alone.map(|it| it.inventory(before)).transpose()?,
            },
        };
        let mut pushes = numbered(dir, "repairs-", ".json")?;
        pushes.sort_unstable();
        let mut repairs = Vec::new();
        for (number, found) in (1..).zip(pushes) {
            let name = repairs_file(number);
            let one = if number == found {
                load::<Push>(dir, &name, place)?
            } else {
                None
            };
            repairs
                .push(one.ok_or_else(|| format!("{}: it isn't there", dir.join(name).display()))?);
        }
        Ok(Round {
            dispute: load(dir, DISPUTE, place)?,
            rechecked: kept(dir, RECHECKED, place)?,
            checked,
            claims,
            settlement: match load(dir, SETTLED_ANEW, place)? {
                Some(anew) => Some(anew),
                None => load(dir, SETTLEMENT, place)?,
            },
            contest: load(dir, CONTESTED, place)?,
            repairs,
            gaps: load::<Gaps>(dir, GAPS, place)?.map_or_else(Vec::new, |it| it.gaps),
        })
    }

    /// Every round that has begun, in order.
    #[must_use]
    pub fn rounds(&self) -> &[Round] {
        &self.rounds
    }

    /// The keys of the owner's hand-back that the review fills, once it has ended. A
    /// defect that came back counts once. `reviewers` says of each round who answered
    /// for whom and who was out. It names the records and the remainder in the step's
    /// directory, and in that of the run which called them every attempt of every call.
    #[must_use]
    pub fn hand_back(&self) -> Vec<(&'static str, String)> {
        let who = self.rounds.iter().zip(1..).filter_map(|(round, number)| {
            let answered = &round.claims.as_ref()?.answered;
            let mut names: Vec<_> = (answered.iter())
                .map(|it| {
                    let role = it.stands_for.as_ref();
                    role.map_or_else(
                        || it.reviewer.to_string(),
                        |role| format!("{} (for {role})", it.reviewer),
                    )
                })
                .collect();
            let out: BTreeSet<_> = round.gaps.iter().map(|it| &it.reviewer).collect();
            names.extend(out.iter().map(|who| format!("(out: {who})")));
            Some(format!("{number} {}", names.join(" ")))
        });
        let items = || {
            let settled = self.rounds.iter().filter_map(|it| it.settlement.as_ref());
            (settled.flat_map(|it| &it.items)).filter(|it| it.known.is_none())
        };
        let count = |is: &dyn Fn(&Item) -> bool| items().filter(|it| is(it)).count().to_string();
        let critical = count(&|it| {
            let severity = Severity::Critical;
            matches!(&it.outcome, Settled::Repair { severity: of, .. } if *of == severity)
        });
        let rounds = self.rounds.len();
        let last = u32::try_from(rounds).unwrap_or(u32::MAX);
        let reviewers = format!(
            "{}; {critical} of the blocking critical; records review-1 to review-{rounds}; calls {REVIEWS}/{}; left {}",
            who.collect::<Vec<_>>().join(", "),
            unit_name(&self.first.unit),
            file_name(last, 1)
        );
        vec![
            ("reviewers", reviewers),
            ("contested", count(&|it| it.split().is_some())),
            ("rounds", rounds.to_string()),
            (
                "blocking",
                count(&|it| matches!(it.outcome, Settled::Repair { .. })),
            ),
            (
                "other",
                count(&|it| matches!(it.outcome, Settled::Left | Settled::File)),
            ),
        ]
    }

    /// Ask the review's history something, as for the next operation.
    pub fn history<T>(&self, ask: impl FnOnce(&History<'_>) -> T) -> T {
        ask(&History {
            place: &self.first,
            rounds: &self.rounds,
        })
    }
}

/// Keep the check that opens its round, or the one after what its owner disputed.
///
/// # Errors
/// Another one is there, or it can't be written.
pub fn keep_checked(dir: &Path, checked: &Checked) -> Result<(), String> {
    let name = if checked.dispute.is_some() {
        RECHECKED
    } else {
        CHECKED
    };
    let place = &checked.call.place;
    let dir = begin(&folder(dir, place.round))?;
    let _held = held_in_turn(&dir)?;
    match kept::<Checked>(&dir, name, place)? {
        None => save(&dir, name, checked),
        Some(before) if before == *checked => Ok(()),
        Some(_) => Err(format!("{place} was checked with another result")),
    }
}

/// Keep what the owner disputes of a round's check, once.
///
/// # Errors
/// Something else was disputed, the check has no such open repair, or it can't be written.
pub fn keep_dispute(dir: &Path, place: &Place, items: Vec<Contested>) -> Result<(), String> {
    let dir = begin(&folder(dir, place.round))?;
    let _held = held_in_turn(&dir)?;
    if let Some(before) = load::<Dispute>(&dir, DISPUTE, place)? {
        return if before.items == items {
            Ok(())
        } else {
            Err("this round's check was disputed already, and its owner does it once".to_owned())
        };
    }
    let checked = kept::<Checked>(&dir, CHECKED, place)?;
    let checked = checked.ok_or_else(|| format!("{place} has no check"))?;
    let dispute = Dispute {
        place: place.clone(),
        checked: RecordRef::of(&checked, &write(&checked)?),
        items,
    };
    save(
        &dir,
        DISPUTE,
        &public(&dispute).map_err(|fault| fault.to_string())?,
    )
}

/// Keep the undecided claims of a round.
///
/// # Errors
/// Others are there, or they can't be written.
pub fn keep_claims(dir: &Path, claims: &Inventory) -> Result<(), String> {
    let dir = begin(&folder(dir, claims.place.round))?;
    let _held = held_in_turn(&dir)?;
    match load::<Inventory>(&dir, CLAIMS, &claims.place)? {
        None => save(&dir, CLAIMS, claims),
        Some(before) if before == *claims => Ok(()),
        Some(_) => Err(format!("{} has other claims", claims.place)),
    }
}

/// Keep the assignments of a round that nobody took.
///
/// # Errors
/// Others are there, or they can't be written.
pub fn keep_gaps(dir: &Path, gaps: &Gaps) -> Result<(), String> {
    let dir = begin(&folder(dir, gaps.place.round))?;
    let _held = held_in_turn(&dir)?;
    match load::<Gaps>(&dir, GAPS, &gaps.place)? {
        None => save(&dir, GAPS, gaps),
        Some(before) if before == *gaps => Ok(()),
        Some(_) => Err(format!("{} has other gaps", gaps.place)),
    }
}

/// Keep the answers to a push, after those of the pushes before, with what the
/// push changed, `clone` having every commit. The same ones again change
/// nothing.
///
/// # Errors
/// The answers don't fit the review or what the push did, which nothing then
/// keeps, so they can be given again. A change that can't be read, and records
/// that can't be written.
pub async fn keep_repairs(
    dir: &Path,
    clone: &ReviewClone<'_>,
    repairs: &Repairs,
) -> Result<(), String> {
    let place = &repairs.place;
    let own = begin(&folder(dir, place.round))?;
    let _held = held_in_turn(&own)?;
    let first = Place {
        round: 1,
        ..place.clone()
    };
    let mut child = Child::load(dir, &first)?;
    let now = child.rounds.len();
    let last = (child.rounds.last_mut())
        .filter(|_| now == usize::from(place.round))
        .ok_or_else(|| format!("{place} isn't the review's last round"))?;
    if last.repairs.last().is_some_and(|it| it.repairs == *repairs) {
        return Ok(());
    }
    let before = match (last.repairs.last(), &last.claims) {
        (Some(push), _) => push.repairs.revisions.clone(),
        (None, Some(claims)) => claims.revisions.clone(),
        (None, None) => return Err(format!("{place}: nobody reviewed anything")),
    };
    let mut changes = Vec::new();
    for now in &repairs.revisions {
        if let Some(old) = before.iter().find(|it| it.of == now.of) {
            changes.extend(touched(clone, old, now).await?);
        }
    }
    let mut push = Push {
        repairs: repairs.clone(),
        changes,
        seen: Vec::new(),
    };
    last.repairs.push(push.clone());
    let number = last.repairs.len();
    child.history(|history| history.next(&[]))?;
    let is_read = child.history(|it| it.opened(place.round + 1)).is_some();
    if !is_read && push.needs_check() {
        // Nobody checks it, so what it repairs has to be on record.
        let agreed = child.history(Agreed::of)?;
        let causes = agreed.outside.last().map_or(&[][..], Vec::as_slice);
        push.seen = hold_to_failure(dir, clone.dir(), causes, (&before, &repairs.revisions))?;
        hold_to_answers(clone.dir(), &push)?;
    }
    let file = Posted::at("answer", write(&push)?);
    bundle_comments(&place.unit, &[file]).map_err(|why| {
        format!("the answer, or the name of a file that it changed, can't be posted: {why}")
    })?;
    save(&own, &repairs_file(number), &push)
}

pub(super) fn begin(dir: &Path) -> Result<PathBuf, String> {
    fs::create_dir_all(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    Ok(dir.to_path_buf())
}

/// The record `name` of the round `place`, whoever in the round wrote it.
pub(super) fn kept<T: larch_core::review_engine::record::Record>(
    dir: &Path,
    name: &str,
    place: &Place,
) -> Result<Option<T>, String>
where
    T::Id: AsRef<Place>,
{
    let path = dir.join(name);
    let found = read_at(name, text(&path)?.as_deref(), place);
    found.map_err(|fault| fault.to_string())
}

/// What a push changed of a PR, `None` when it stands where it stood. What came
/// from the target alone is named by no path.
///
/// # Errors
/// A commit or a change that can't be read.
pub async fn touched(
    clone: &ReviewClone<'_>,
    old: &Revision,
    now: &Revision,
) -> Result<Option<Touched>, String> {
    if old.head == now.head {
        return Ok(None);
    }
    let files = moved_files(clone, (old, now)).await?;
    let digest = made_of(clone, (&old.head, &now.head), &files)?;
    let paths = files.iter();
    Ok(Some(Touched {
        change: Change {
            pr: now.of.clone(),
            from: old.head.clone(),
            to: now.head.clone(),
            digest,
        },
        paths: paths
            .filter(|(origin, _)| *origin != Origin::Target)
            .map(|(_, path)| path.clone())
            .collect(),
        equivalent: equivalent(clone, (old, now)).await?,
    }))
}

/// The digest of what became of `files` between two commits. It is made of git's
/// own names for the contents, so it is the same in every clone, whatever its
/// settings are.
fn made_of(
    clone: &ReviewClone<'_>,
    (from, to): (&Commit, &Commit),
    files: &[(Origin, String)],
) -> Result<Digest, String> {
    let repository = clone.repository()?;
    let unread = |commit: &Commit, error| format!("cannot read {commit} in the clone: {error}");
    let id = |commit: &Commit| -> Result<ObjectId, String> {
        (repository.resolve_revision(&GitRevision::new(commit.as_str())))
            .map_err(|error| unread(commit, error))
    };
    let ids = [(from, id(from)?), (to, id(to)?)];
    let mut text = String::new();
    for (origin, path) in files {
        let _ = write!(text, "{origin:?} {path:?}");
        for (commit, id) in &ids {
            let entry = repository.entry_at_commit(id, &GitPath::new(path.as_bytes()));
            let _ = match entry.map_err(|error| unread(commit, error))? {
                Some((mode, object)) => write!(text, " {:o} {}", mode.raw(), object.to_hex()),
                None => write!(text, " -"),
            };
        }
        text.push('\n');
    }
    Ok(Digest::of(&text))
}

/// The numbers of the entries of `dir` called `<before><number><after>`.
fn numbered(dir: &Path, before: &str, after: &str) -> Result<Vec<usize>, String> {
    let names = names(dir)?;
    let numbers = names.iter().filter_map(|name| {
        let number = name.strip_prefix(before)?.strip_suffix(after)?;
        number.parse().ok()
    });
    Ok(numbers.collect())
}

/// The names in `dir`, in order; none when it isn't there.
pub fn names(dir: &Path) -> Result<Vec<String>, String> {
    let failed = |error: std::io::Error| format!("{}: {error}", dir.display());
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(failed(error)),
    };
    let mut names = Vec::new();
    for entry in entries {
        let name = entry.map_err(failed)?.file_name();
        names.extend(name.into_string().ok());
    }
    names.sort();
    Ok(names)
}
