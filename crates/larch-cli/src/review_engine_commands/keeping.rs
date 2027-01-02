//! A review's evidence on disk and in comments (#9550): each reviewer's own
//! answer and conversation, by its id.
//!
//! An answer is kept once, from the one attempt that the conversation holds
//! for the work's. Posted, the first comment of it that counts is everyone's:
//! a machine that finds another one there takes that. The same post twice does
//! no harm, so a post whose outcome nobody knows is simply made again.

use super::{
    child_rounds::{GAPS, folder, keep_checked, names},
    confirming::{IN_PRIVATE, keep_confirmed},
    discussing::{SETTLEMENT, positions_file},
    driving::{
        CONVERSATION, Ended, Launcher, Work, asked, drive, is_bound, keep, load, replied,
        restored_file, save, text,
    },
    sorting::{CLAIMS, PLAN, SORTED},
};
use crate::{
    implement_epic_commands::round_files::{comments_of, run_account},
    run_and_debug_commands::review::{held, held_in_turn},
};
use larch_core::{
    implement_epic::{
        forge::{FailureKind, RunForge},
        inputs::RENAMED_FILE,
        rounds::{IdComment, order_key},
        table::project_of,
    },
    review_engine::{
        call::{CallId, Duty},
        checked::Checked,
        claims::{Inventory, Sorting},
        confirmed::Confirmed,
        conversation::{Conversation, ConversationId, review_of},
        evidence::{AnswerFile, Findings, unit_name},
        position::Positions,
        posted::{
            Answer, ConversationFile, Posted, Restored, answer_file, bundle_comments, for_everyone,
            named_alone, public, read_answer, record_comments, restore, shown, units,
        },
        record::{Record, RecordRef, take, write},
        rounds::ROUNDS,
        subject::{Assignment, Digest, Party, Place, Unit},
    },
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

/// What no comment holds of a review.
const ONLY_LOCAL: &str = "only on the machine that ran it: the programs' replies, output and own \
    sessions, the files staged for each call, the discussion's requests and why a negotiator was out";

/// The directory of a run's reviews, below the run's own. The costs read the
/// conversations there.
pub const REVIEWS: &str = "reviews";
/// The record of a round's inputs, in the round's directory.
pub const INPUTS: &str = "inputs.json";

/// The digest of what each pull request said of itself when the check of the next round began.
pub const DESCRIBED: &str = "descriptions.json";

/// What the review's pull request is known to have: a digest for each file's name.
pub const POSTED: &str = "posted.json";
/// Which comments are from before a repository of the run moved.
pub const CUT: &str = "moved.json";

/// See [`CUT`].
#[derive(Deserialize, Serialize)]
struct Cut {
    /// The digest of the changes of name that it is of.
    names: Digest,
    /// The last comment from before.
    last: String,
}

/// The files of a round in the step's directory that nothing else of the review gives.
/// Those of `repairs-<k>.json` are the pushes.
const OF_ROUND: [&str; 8] = [
    INPUTS, DESCRIBED, GAPS, CLAIMS, PLAN, SORTED, SETTLEMENT, IN_PRIVATE,
];

/// Which files of a review go to its pull request with their words.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Shown {
    /// All, but where anyone may read them: there none that tells of a claim about
    /// security.
    ToReaders,
    /// None that has words of the review, whoever may read them there.
    NamesAlone,
}

/// Where the evidence of one review is.
pub struct Keeper<'a> {
    /// The directory of the run's reviews, [`REVIEWS`].
    pub root: &'a Path,
    pub subject: &'a str,
    pub unit: &'a Unit,
}

/// The directory of each conversation in `answers`, the folder of one review.
fn conversations_in(answers: &Path) -> Result<Vec<PathBuf>, String> {
    let mut found = Vec::new();
    for role in names(answers)? {
        let role = answers.join(role);
        if role.is_dir() {
            let own = names(&role)?.into_iter().map(|it| role.join(it));
            found.extend(own.filter(|it| it.join(CONVERSATION).is_file()));
        }
    }
    Ok(found)
}

/// The directory of each conversation of every review in `root`, as
/// [`Keeper::root`] has it.
pub fn every_conversation(root: &Path) -> Result<Vec<PathBuf>, String> {
    let mut found = Vec::new();
    for unit in names(root)? {
        let unit = root.join(unit);
        if unit.is_dir() {
            found.extend(conversations_in(&unit)?);
        }
    }
    Ok(found)
}

impl Keeper<'_> {
    fn place(&self, round: u8) -> Place {
        Place {
            subject: self.subject.to_owned(),
            unit: self.unit.clone(),
            round,
        }
    }

    /// The directory of the conversation of `role` on `assignment`.
    ///
    /// A stand-in's calls are recorded in that of the role it stands for, under
    /// one lock, so that neither launches beside the other. Each call has a
    /// directory of its own below it, by who answers.
    #[must_use]
    pub fn conversation(&self, role: &Party, assignment: &Assignment) -> PathBuf {
        directory(
            self.root,
            &ConversationId::new(&self.place(1), role, assignment),
        )
    }

    /// The directory of the discussion of `round`, for
    /// [`Held::open`](super::discussing::Held::open).
    #[must_use]
    pub fn discussion(&self, round: u8) -> PathBuf {
        self.answers().join(format!("discussion-{round}"))
    }

    fn answers(&self) -> PathBuf {
        self.root.join(unit_name(self.unit))
    }

    /// The directory and the name of an answer's file.
    fn at(&self, file: &AnswerFile) -> (PathBuf, String) {
        match file.duty {
            Duty::Position => (
                self.discussion(file.round),
                positions_file(1, &file.reviewer),
            ),
            Duty::Discuss => (
                self.discussion(file.round),
                positions_file(2, &file.reviewer),
            ),
            Duty::Search | Duty::Sort | Duty::Join | Duty::Check | Duty::Confirm => {
                (self.answers(), file.to_string())
            }
        }
    }

    /// The answer that `file` holds here, `None` when there is none.
    ///
    /// # Errors
    /// A file that can't be read, or holds another record.
    pub fn kept<T: Answer>(&self, file: &AnswerFile) -> Result<Option<T>, String> {
        let (dir, name) = self.at(file);
        (text(&dir.join(name))?)
            .map(|text| read_answer(&self.place(file.round), file, &text))
            .transpose()
    }

    /// [`Self::kept`], if it stands: the conversation here took each part of it.
    fn standing<T: Answer>(&self, file: &AnswerFile) -> Result<Option<T>, String> {
        let kept = self.kept::<T>(file)?;
        Ok(match kept {
            Some(answer) if untaken(self.root, answer.calls())?.is_none() => Some(answer),
            _ => None,
        })
    }

    /// Have `work` answered as [`drive`] does it, and keep the answer. One that is
    /// kept already, restored ones included, is given again and calls nobody.
    /// `fits` refuses an answer to another question, such as one about other
    /// commits.
    ///
    /// # Errors
    /// As [`drive`], what `fits` refuses, and an answer that differs from the one
    /// kept.
    pub fn answer<T: Answer>(
        &self,
        work: &Work<'_, T>,
        fits: &dyn Fn(&T) -> Result<(), String>,
        launch: &mut Launcher<'_>,
    ) -> Result<Ended<T>, String> {
        let call = work.call;
        self.owns(call.as_ref())?;
        is_bound(work)?;
        // Whoever answered for the role, the conversation says.
        let conversation = self.conversed(&ConversationId::of(call))?;
        if let Some(by) = conversation.as_ref().and_then(|it| it.answered_by(call))
            && let Some(file) = answer_file(by)
            && let Some(answer) = self.standing::<T>(&file)?
            && answer.calls().contains(by)
        {
            fits(&answer)?;
            return Ok(Ended::Answered(answer));
        }
        let ended = drive(work, launch)?;
        if let Ended::Answered(answer) = &ended {
            fits(answer)?;
            self.keep(answer)?;
        }
        Ok(ended)
    }

    /// Have the answers to the work of `calls`, one role's first and its
    /// stand-in's, read again from their replies as answers about `bound`. What
    /// it was bound to before has to be the same work under another name.
    /// Nobody is called for it.
    ///
    /// # Errors
    /// A call of it runs, or a record can't be changed.
    pub fn read_anew(&self, calls: &[CallId], bound: &str) -> Result<(), String> {
        let Some(first) = calls.first() else {
            return Ok(());
        };
        let dir = directory(self.root, &ConversationId::of(first));
        if text(&dir.join(asked(first)))?.is_none() {
            return Ok(());
        }
        let _held = held(&dir)?;
        for file in calls.iter().filter_map(answer_file) {
            let (answers, name) = self.at(&file);
            let path = answers.join(name);
            match fs::remove_file(&path) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                    return Err(format!("{}: {error}", path.display()));
                }
                _ => {}
            }
        }
        keep(&dir, &asked(first), bound.as_bytes())
    }

    /// Refuse what is of another review.
    fn owns(&self, place: &Place) -> Result<(), String> {
        if *place == self.place(place.round) {
            Ok(())
        } else {
            Err(format!("{place} is of another review"))
        }
    }

    /// Refuse a record that no answer of this review refers to: one of another
    /// review than its own, and than the one its conversations belong to.
    fn refers(&self, place: &Place) -> Result<(), String> {
        let round = place.round;
        if *place
            == (Place {
                round,
                ..review_of(&self.place(1))
            })
        {
            Ok(())
        } else {
            self.owns(place)
        }
    }

    /// Keep `answer`, one that [`Self::answer`] didn't bring, such as a check's.
    ///
    /// # Errors
    /// It is of another review or not in its public form, or another one is kept.
    pub fn keep<T: Answer>(&self, answer: &T) -> Result<(), String> {
        self.owns(answer.id().as_ref())?;
        let file = answer.file();
        if public(answer).map_err(|fault| fault.to_string())? != *answer {
            return Err(format!("{file} is not in its public form"));
        }
        let (dir, name) = self.at(&file);
        fs::create_dir_all(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
        let _held = held_in_turn(&dir)?;
        // One that doesn't stand, or has fewer parts, gives way.
        match self.standing::<T>(&file)? {
            Some(before) if before == *answer => Ok(()),
            Some(before) if !answer.extends(&before) => {
                Err(format!("{file} holds another answer already"))
            }
            _ => keep(&dir, &name, write(answer)?.as_bytes()),
        }
    }

    fn conversed(&self, id: &ConversationId) -> Result<Option<Conversation>, String> {
        load(&directory(self.root, id), CONVERSATION, id)
    }

    /// Keep `record`, which answers refer to, and post it on `target`.
    ///
    /// # Errors
    /// The post isn't confirmed: posting it again is safe.
    pub async fn post_record<T: Record + Sync>(
        &self,
        forge: &dyn RunForge,
        target: &str,
        record: &T,
    ) -> Result<RecordRef, String> {
        let (name, bodies) = record_comments(record)?;
        self.refers(&name.place)?;
        keep(&self.records()?, &name.file(), write(record)?.as_bytes())?;
        if !self.read(forge, target).await?.holds(&name) {
            send(forge, target, &bodies).await?;
            if !self.read(forge, target).await?.holds(&name) {
                return Err(format!(
                    "nothing on {target} shows that {name} was posted: post it again"
                ));
            }
        }
        Ok(name)
    }

    /// Every record of kind `T` that the run's account posted on `target`, with its
    /// name.
    ///
    /// # Errors
    /// The comments or one of these records can't be read.
    pub async fn records_on<T: Record>(
        &self,
        forge: &dyn RunForge,
        target: &str,
    ) -> Result<Vec<(T, RecordRef)>, String> {
        let restored = self.read(forge, target).await?;
        tell(target, skipped_records(&restored));
        records_of(&restored)
    }

    fn records(&self) -> Result<PathBuf, String> {
        let dir = self.answers().join("records");
        fs::create_dir_all(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
        Ok(dir)
    }

    /// What of the review is to be on its pull request, in the order in which it came
    /// about: the conversations, the answers, and the records of each round in
    /// `step_dir`. A judge's conversation counts only with the claims that it sorted, so
    /// it waits for them. What follows from these isn't among them.
    pub(super) fn files(&self, step_dir: &Path) -> Result<Vec<Posted>, String> {
        let mut files = Vec::new();
        for path in self.conversations()? {
            let name = path.display().to_string();
            let text = text(&path.join(CONVERSATION))?.unwrap_or_default();
            let conversation: Conversation =
                take(&name, &text).map_err(|fault| fault.to_string())?;
            let is_sorted = |call: &CallId| {
                !matches!(call.duty, Duty::Sort | Duty::Join)
                    || folder(step_dir, call.place.round).join(SORTED).exists()
            };
            if !conversation.calls.iter().all(|call| is_sorted(&call.id)) {
                continue;
            }
            let whose = ConversationFile {
                role: conversation.id.reviewer.clone(),
                assignment: conversation.id.assignment.clone(),
            };
            files.push(Posted {
                name: whose.to_string(),
                text: write(&shown(&conversation).map_err(|fault| fault.to_string())?)?,
            });
        }
        for name in names(&self.answers())? {
            if let Some(round) = name.strip_prefix("discussion-") {
                let round = round
                    .parse()
                    .map_err(|_| format!("{name}: it is no round's"))?;
                let dir = self.discussion(round);
                for name in names(&dir)? {
                    if name.starts_with("positions-") && name.strip_suffix(".json").is_some() {
                        let text = text(&dir.join(&name))?.unwrap_or_default();
                        let one: Positions = take(&name, &text).map_err(|why| why.to_string())?;
                        files.extend(self.to_post::<Positions>(&one.file())?);
                    }
                }
                continue;
            }
            let Some(file) = AnswerFile::parse(&name) else {
                continue;
            };
            files.extend(match file.duty {
                Duty::Search => self.to_post::<Findings>(&file)?,
                Duty::Check => self.to_post::<Checked>(&file)?,
                Duty::Confirm => self.to_post::<Confirmed>(&file)?,
                Duty::Position | Duty::Discuss | Duty::Sort | Duty::Join => None,
            });
        }
        for round in 1..=ROUNDS {
            let dir = folder(step_dir, round);
            let there = names(&dir)?;
            let pushes = there.iter().filter(|it| it.starts_with("repairs-"));
            for name in OF_ROUND.iter().copied().chain(pushes.map(String::as_str)) {
                if let Some(text) = text(&dir.join(name))? {
                    // Claims to be sorted follow from the answers.
                    if name == CLAIMS {
                        let claims: Inventory = take(name, &text).map_err(|why| why.to_string())?;
                        if claims.sorting == Sorting::Pending {
                            continue;
                        }
                    }
                    files.push(Posted::at(&format!("review-{round}/{name}"), text));
                }
            }
        }
        Ok(files)
    }

    /// The answer that `file` holds here, as it is posted.
    fn to_post<T: Answer>(&self, file: &AnswerFile) -> Result<Option<Posted>, String> {
        let answer: Option<T> = self.standing(file)?;
        answer
            .map(|answer| {
                Ok(Posted {
                    name: file.to_string(),
                    text: write(&answer)?,
                })
            })
            .transpose()
    }

    /// The directory of each conversation here.
    pub fn conversations(&self) -> Result<Vec<PathBuf>, String> {
        conversations_in(&self.answers())
    }

    /// Have on `target`, the review's pull request, everything of the review that is
    /// here, with the records of its rounds in `step_dir`: what isn't there goes there
    /// in one piece, and is read back. What of it goes there by name alone, `shown` says:
    /// `keep` is given all of it before that, for [`Self::bring_back`] on this machine.
    ///
    /// # Errors
    /// What `keep` can't do. The post isn't confirmed, and the same again is safe: it repeats nothing. Or
    /// another machine went on with the review otherwise.
    pub async fn post_all(
        &self,
        forge: &dyn RunForge,
        target: &str,
        step_dir: &Path,
        shown: Shown,
        keep_whole: &(dyn Fn(&str) -> Result<(), String> + Sync),
    ) -> Result<(), String> {
        let whole = self.files(step_dir)?;
        let known = self.answers().join(POSTED);
        let before: BTreeMap<String, String> = (text(&known)?)
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        let named = |file: &Posted| {
            let of = Digest::of(&file.text).as_str().to_owned();
            (format!("{target} {}", file.name), of)
        };
        let now: BTreeMap<String, String> = whole.iter().map(named).collect();
        if now
            .iter()
            .all(|(name, digest)| before.get(name) == Some(digest))
        {
            return Ok(());
        }
        let project = project_of(target).ok_or_else(|| format!("`{target}` is no PR reference"))?;
        let settings = forge.settings(project).await;
        let settings =
            settings.map_err(|why| format!("cannot read {project}'s settings: {why}"))?;
        let silent = |file: &Posted| {
            let of_calls = file.name.starts_with("conversation-");
            of_calls
                || [INPUTS, DESCRIBED, PLAN]
                    .iter()
                    .any(|name| file.name.ends_with(name))
        };
        let files = if shown == Shown::NamesAlone {
            named_alone(whole.clone(), &silent)
        } else if settings.public_files {
            for_everyone(whole.clone(), &silent)?
        } else {
            whole.clone()
        };
        if files != whole {
            let all: Vec<_> = whole.iter().map(|it| (&it.name, &it.text)).collect();
            keep_whole(&serde_json::to_string(&all).map_err(|error| error.to_string())?)?;
        }
        let left = |restored: &Restored| -> Result<Vec<Posted>, String> {
            let mut left = Vec::new();
            for file in &files {
                if !restored
                    .has(file)
                    .map_err(|why| format!("{target}: {why}"))?
                {
                    left.push(file.clone());
                }
            }
            Ok(left)
        };
        let (comments, account) = posts(forge, target).await?;
        self.moved((target, &before), &comments)?;
        let comments = self.counted(comments)?;
        let there = self.restored(self.unit, &comments, &account)?;
        let due = left(&there)?;
        if !due.is_empty() {
            let mut bodies = bundle_comments(self.unit, &due)?;
            // A part that is there already was posted before a stop.
            bodies.retain(|body| {
                let same =
                    |it: &IdComment| it.author == account && it.body.trim_end() == body.trim_end();
                !comments.iter().any(same)
            });
            send(forge, target, &bodies).await?;
            if let Some(one) = left(&self.read(forge, target).await?)?.first() {
                return Err(format!(
                    "nothing on {target} shows that {} was posted: post it again",
                    one.name
                ));
            }
        }
        let text = serde_json::to_string_pretty(&now).map_err(|error| error.to_string())?;
        keep(&self.answers(), POSTED, text.as_bytes())
    }

    /// Bring the review that `target` holds back to this machine, which has nothing of
    /// it, with the records of its rounds in `step_dir`. `false` where there is none. What
    /// of it is private, `whole` has: the text that [`Self::post_all`] had kept. The inner
    /// error is something private that isn't in `whole`: then only the machine that ran it
    /// goes on.
    ///
    /// # Errors
    /// The comments can't be read, or a file can't be read or written.
    pub async fn bring_back(
        &self,
        forge: &dyn RunForge,
        target: &str,
        step_dir: &Path,
        whole: Option<&str>,
    ) -> Result<Result<bool, String>, String> {
        let (mut comments, account) = posts(forge, target).await?;
        let kept: Vec<(String, String)> = (whole.map(serde_json::from_str).transpose())
            .map_err(|why| format!("what this machine kept of the review: {why}"))?
            .unwrap_or_default();
        let kept: Vec<Posted> = (kept.into_iter())
            .map(|(name, text)| Posted { name, text })
            .collect();
        if !kept.is_empty() {
            // Read as if it had been posted there.
            let bodies = bundle_comments(self.unit, &kept)?.into_iter();
            comments.extend(bodies.map(|body| IdComment {
                id: HERE.to_owned(),
                author: account.clone(),
                body,
            }));
        }
        let restored = self.restored(self.unit, &comments, &account)?;
        tell(
            target,
            restored.skipped.iter().filter(|it| !it.contains(HERE)),
        );
        let inputs = format!("review-1/{INPUTS}");
        if !restored.files.contains_key(&inputs) {
            return Ok(Ok(false));
        }
        let is_kept = |name: &str| kept.iter().any(|it| it.name == name);
        if let Some((name, claims)) = (restored.withheld.iter()).find(|(name, _)| !is_kept(name)) {
            let claims: Vec<&str> = claims.iter().map(String::as_str).collect();
            return Ok(Err(format!(
                "{target} has the review without {name}, which {}: it is kept private, so only the machine that ran the review can go on with it",
                if claims.is_empty() {
                    "may tell of something private".to_owned()
                } else {
                    format!("tells of {}", claims.join(", "))
                }
            )));
        }
        self.take_over(&comments, &account)?;
        for checked in restored.checks.values() {
            keep_checked(step_dir, checked)?;
        }
        for confirmed in restored.confirmed.values() {
            keep_confirmed(step_dir, confirmed)?;
        }
        // The inputs of the first round are last: with them the review is here.
        let last = |path: &&String| **path == inputs;
        let paths = restored.files.keys();
        for path in paths
            .clone()
            .filter(|it| !last(it))
            .chain(paths.filter(last))
        {
            let (round, name) =
                of_round(path).ok_or_else(|| format!("{path} is no record of a round"))?;
            let dir = folder(step_dir, round);
            fs::create_dir_all(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
            if name == SETTLEMENT {
                for file in restored
                    .positions
                    .values()
                    .filter(|it| it.place.round == round)
                {
                    let name = positions_file(file.exchange, &file.by);
                    save(&dir, &name, file)?;
                }
            }
            keep(&dir, name, restored.files[path].as_bytes())?;
        }
        Ok(Ok(true))
    }

    /// What `comments` of `account` have of the review `unit`.
    fn restored(
        &self,
        unit: &Unit,
        comments: &[IdComment],
        account: &str,
    ) -> Result<Restored, String> {
        let counted = self.counted(comments.to_vec())?;
        Ok(restore(self.subject, unit, &counted, &[account]))
    }

    /// Those of `comments` that count: all but what [`Self::moved`] noted.
    fn counted(&self, mut comments: Vec<IdComment>) -> Result<Vec<IdComment>, String> {
        if let Some(cut) = self.cut()? {
            comments.retain(|it| order_key(0, &it.id) > order_key(0, &cut.last));
        }
        Ok(comments)
    }

    fn cut(&self) -> Result<Option<Cut>, String> {
        let file = self.answers().join(CUT);
        let read = |text: String| {
            serde_json::from_str(&text).map_err(|why| format!("{}: {why}", file.display()))
        };
        text(&file)?.map(read).transpose()
    }

    /// Note the last of `comments` as one from before a repository of the run moved, once for
    /// each move, when nothing was `posted` on `target` since. The records here have the new
    /// name, and go there whole: what they don't go on from is no other machine's.
    fn moved(
        &self,
        (target, posted): (&str, &BTreeMap<String, String>),
        comments: &[IdComment],
    ) -> Result<(), String> {
        let run = self.root.parent();
        let names = run.map_or(Ok(None), |run| text(&run.join(RENAMED_FILE)))?;
        let (Some(names), Some(last)) =
            (names, comments.iter().max_by_key(|it| order_key(0, &it.id)))
        else {
            return Ok(());
        };
        let of = format!("{target} ");
        let names = Digest::of(&names);
        if posted.keys().any(|name| name.starts_with(&of))
            || self.cut()?.is_some_and(|cut| cut.names == names)
        {
            return Ok(());
        }
        let cut = Cut {
            names,
            last: last.id.clone(),
        };
        let text = serde_json::to_string(&cut).map_err(|error| error.to_string())?;
        keep(&self.answers(), CUT, text.as_bytes())
    }

    async fn read(&self, forge: &dyn RunForge, target: &str) -> Result<Restored, String> {
        let (comments, account) = posts(forge, target).await?;
        self.restored(self.unit, &comments, &account)
    }

    #[cfg(test)]
    pub async fn fetch(&self, forge: &dyn RunForge, target: &str) -> Result<Vec<String>, String> {
        let (comments, account) = posts(forge, target).await?;
        self.take_over(&comments, &account)
    }

    /// Bring back from the `comments` of `account` every answer, record and conversation
    /// that is not here, and say what was brought, what was here, which comments don't
    /// count, and at the end what no comment holds.
    ///
    /// The work of a call whose answer was never posted is due again, and what
    /// the conversation here didn't take isn't brought. A conversation that goes
    /// on from the one here takes its place.
    ///
    /// # Errors
    /// A file can't be read or written.
    fn take_over(&self, comments: &[IdComment], account: &str) -> Result<Vec<String>, String> {
        let restored = self.restored(self.unit, comments, account)?;
        let mut lines = restored.skipped.clone();
        let records = self.records()?;
        for (name, record) in &restored.records {
            if text(&records.join(name))?.is_some_and(|here| here == *record) {
                lines.push(format!("kept {name}"));
            } else {
                keep(&records, name, record.as_bytes())?;
                lines.push(format!("fetched {name}"));
            }
        }
        for (file, conversation) in &restored.conversations {
            let dir = self.conversation(&file.role, &file.assignment);
            fs::create_dir_all(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
            let _held = held_in_turn(&dir)?;
            if let Some(here) = self.conversed(&conversation.id())? {
                let here = shown(&here).map_err(|fault| fault.to_string())?;
                if here.goes_on_from(conversation) || !conversation.goes_on_from(&here) {
                    lines.push(format!("kept {file}"));
                    continue;
                }
            }
            let mut conversation = conversation.clone();
            let mut there = BTreeMap::new();
            for call in conversation.calls.iter().filter(|call| call.answered()) {
                let posted = self.restored(&call.id.place.unit, comments, account)?;
                let answer = posted.text(&call.id);
                // A judge's decisions are in the round's claims.
                let is_here = answer.is_some() || replied(&dir, &call.launched())?;
                if is_here || answer_file(&call.id).is_none() {
                    there.insert(call.id.clone(), answer);
                }
            }
            conversation.lose_answers(|call| there.contains_key(call));
            for (call, answer) in there {
                if let Some(answer) = answer {
                    keep(&dir, &restored_file(&call), answer.as_bytes())?;
                }
            }
            save(&dir, CONVERSATION, &conversation)?;
            lines.push(format!("fetched {file}"));
        }
        self.bring(&restored.findings, &mut lines)?;
        self.bring(&restored.checks, &mut lines)?;
        self.bring(&restored.confirmed, &mut lines)?;
        self.bring(&restored.positions, &mut lines)?;
        lines.push(ONLY_LOCAL.to_owned());
        Ok(lines)
    }

    fn bring<T: Answer>(
        &self,
        answers: &BTreeMap<AnswerFile, T>,
        lines: &mut Vec<String>,
    ) -> Result<(), String> {
        for (file, answer) in answers {
            if let Some(why) = untaken(self.root, answer.calls())? {
                lines.push(format!("skipped {file}: {why}"));
            } else if (self.standing::<T>(file)?).is_some_and(|here| !answer.extends(&here)) {
                lines.push(format!("kept {file}"));
            } else {
                self.keep(answer)?;
                lines.push(format!("fetched {file}"));
            }
        }
        Ok(())
    }
}

/// The round and the name of a file that [`Keeper::files`] names by its path.
fn of_round(path: &str) -> Option<(u8, &str)> {
    let (round, name) = path.strip_prefix("review-")?.split_once('/')?;
    let round = round.parse().ok().filter(|it| (1..=ROUNDS).contains(it))?;
    let push = |name: &str| {
        let number = name.strip_prefix("repairs-")?.strip_suffix(".json")?;
        number.parse::<u8>().ok()
    };
    (OF_ROUND.contains(&name) || push(name).is_some()).then_some((round, name))
}

/// As [`Keeper::records_on`], of every review of `subject` that has posts there.
///
/// # Errors
/// As there.
pub async fn records_of_all<T: Record>(
    forge: &dyn RunForge,
    subject: &str,
    target: &str,
) -> Result<Vec<(T, RecordRef)>, String> {
    let (comments, account) = posts(forge, target).await?;
    let mut all: Vec<(T, RecordRef)> = Vec::new();
    let mut skipped = BTreeSet::new();
    for unit in units(&comments, &[&account]) {
        let restored = restore(subject, &unit, &comments, &[&account]);
        skipped.extend(skipped_records(&restored).cloned());
        for one in records_of(&restored)? {
            // The check of a cycle's repairs reads the records of the cycle too.
            if !all.iter().any(|(_, name)| *name == one.1) {
                all.push(one);
            }
        }
    }
    tell(target, &skipped);
    Ok(all)
}

/// What stands for the id of a comment where the text is from this machine.
const HERE: &str = "kept here";

/// What was `restored` without a comment that should hold a record, and why.
fn skipped_records(restored: &Restored) -> impl Iterator<Item = &String> {
    let skipped = restored.skipped.iter();
    skipped.filter(|it| it.starts_with("skipped review-"))
}

/// Say which comments of `target` were `skipped`.
fn tell<'a>(target: &str, skipped: impl IntoIterator<Item = &'a String>) {
    for line in skipped {
        eprintln!("{target}: {}", line.escape_debug());
    }
}

/// Every record of kind `T` that was `restored`, with its name.
fn records_of<T: Record>(restored: &Restored) -> Result<Vec<(T, RecordRef)>, String> {
    let own = format!("{}-", T::KIND);
    let named = |name: &&String| {
        let round = name.strip_prefix(&own);
        round.is_some_and(|it| it.starts_with(|first: char| first.is_ascii_digit()))
    };
    let mut all = Vec::new();
    for name in restored.records.keys().filter(named) {
        let text = &restored.records[name];
        let record: T = take(name, text).map_err(|fault| fault.to_string())?;
        let named = RecordRef::of(&record, text);
        all.push((record, named));
    }
    Ok(all)
}

/// The comments of `target`, and the run's own account.
async fn posts(forge: &dyn RunForge, target: &str) -> Result<(Vec<IdComment>, String), String> {
    let account = run_account(forge).await?;
    let comments = comments_of(forge, &[target.to_owned()]).await?;
    Ok((comments, account))
}

/// Post `bodies`, one after the other. An outcome that nobody knows is no failure
/// here: the caller reads the comments then, and sees whether all are there.
async fn send(forge: &dyn RunForge, target: &str, bodies: &[String]) -> Result<(), String> {
    for body in bodies {
        match forge.post_comment(target, body).await {
            Ok(_) => {}
            Err(failure) if matches!(failure.kind, FailureKind::Timeout | FailureKind::Other) => {}
            Err(failure) => return Err(format!("{target}: {failure}")),
        }
    }
    Ok(())
}

/// The directory of a conversation of the reviews in `root`.
fn directory(root: &Path, id: &ConversationId) -> PathBuf {
    root.join(unit_name(&id.as_ref().unit))
        .join(id.reviewer.as_str())
        .join(id.assignment.as_str())
}

/// Why an answer that `calls` gave doesn't stand, `None` where it does: the
/// conversation of each, among the reviews in `root`, must have taken it. This
/// is asked whenever an answer is read, so none that was replaced is ever used.
///
/// # Errors
/// A conversation can't be read.
pub fn untaken(root: &Path, calls: &[CallId]) -> Result<Option<String>, String> {
    for call in calls {
        let id = ConversationId::of(call);
        let taken = load::<Conversation>(&directory(root, &id), CONVERSATION, &id)?
            .map_or_else(|| Err(format!("{id} is not here")), |it| it.takes(call));
        if let Err(why) = taken {
            return Ok(Some(why));
        }
    }
    Ok(None)
}

/// The answer of `call` that came back from a comment, by the conversation's
/// directory `dir`.
///
/// # Errors
/// It can't be read, or is another one.
pub fn restored<T: Answer>(dir: &Path, call: &CallId) -> Result<Option<T>, String> {
    let (Some(file), Some(text)) = (answer_file(call), text(&dir.join(restored_file(call)))?)
    else {
        return Ok(None);
    };
    let answer: T = read_answer(&call.place, &file, &text)?;
    if answer.calls().contains(call) {
        Ok(Some(answer))
    } else {
        Err(format!("{file} is not what {call} answered"))
    }
}
