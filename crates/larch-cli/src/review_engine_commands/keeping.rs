//! A review's evidence on disk and in comments (#9550): each reviewer's own
//! answer and conversation, by its id.
//!
//! An answer is kept once, from the one attempt that the conversation holds
//! for the work's. Posted, the first comment of it that counts is everyone's:
//! a machine that finds another one there takes that. The same post twice does
//! no harm, so a post whose outcome nobody knows is simply made again.

use super::{
    discussing::positions_file,
    driving::{
        CONVERSATION, Ended, Launcher, Work, asked, drive, is_bound, keep, load, replied,
        restored_file, save, text,
    },
};
use crate::{
    implement_epic_commands::round_files::{comments_of, run_account},
    run_and_debug_commands::review::{held, held_in_turn},
};
use larch_core::{
    implement_epic::{
        forge::{FailureKind, RunForge},
        rounds::IdComment,
    },
    review_engine::{
        call::{CallId, Duty},
        conversation::{Conversation, ConversationId, review_of},
        evidence::{AnswerFile, unit_name},
        posted::{
            Answer, ConversationFile, Restored, answer_comments, answer_file,
            conversation_comments, public, read_answer, record_comments, restore, shown,
        },
        record::{Record, RecordRef, take, write},
        subject::{Assignment, Party, Place, Unit},
    },
};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

/// What no comment holds of a review.
const ONLY_LOCAL: &str = "only on the machine that ran it: the programs' replies, output and own \
    sessions, the files staged for each call, the discussion's requests and why a negotiator was out";

/// The directory of a run's reviews, below the run's own. The costs read the
/// conversations there.
pub const REVIEWS: &str = "reviews";

/// Where the evidence of one review is.
pub struct Keeper<'a> {
    /// The directory of the run's reviews, [`REVIEWS`].
    pub root: &'a Path,
    pub subject: &'a str,
    pub unit: &'a Unit,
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
        self.put(answer, false)
    }

    /// Keep `answer`, which is in its public form already. Only one that doesn't
    /// stand, or has fewer parts, gives way to it, or any where this one `counts`
    /// on the forge.
    fn put<T: Answer>(&self, answer: &T, counts: bool) -> Result<(), String> {
        let file = answer.file();
        if public(answer).map_err(|fault| fault.to_string())? != *answer {
            return Err(format!("{file} is not in its public form"));
        }
        let (dir, name) = self.at(&file);
        fs::create_dir_all(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
        let _held = held_in_turn(&dir)?;
        match self.standing::<T>(&file)? {
            Some(before) if before == *answer => Ok(()),
            Some(before) if !counts && !answer.extends(&before) => {
                Err(format!("{file} holds another answer already"))
            }
            _ => keep(&dir, &name, write(answer)?.as_bytes()),
        }
    }

    fn conversed(&self, id: &ConversationId) -> Result<Option<Conversation>, String> {
        load(&directory(self.root, id), CONVERSATION, id)
    }

    /// Post the answer that `file` holds here on `target`, the review's pull
    /// request or issue, and give the one that counts there: another machine may
    /// have posted first, and then that one is kept here too. Its conversation is
    /// there before it, which tells whose answer came too late, and so are the
    /// records it refers to. `fits` is asked as in [`Self::answer`].
    ///
    /// # Errors
    /// What `fits` refuses. The post isn't confirmed, and may be there: posting it
    /// again is safe. Or the answer or its conversation isn't here, it refers to a
    /// record that isn't there, or the one that counts is about other commits,
    /// records or items, or came after another machine went on with the
    /// conversation: that is to be fetched first.
    pub async fn post<T: Answer>(
        &self,
        forge: &dyn RunForge,
        target: &str,
        file: &AnswerFile,
        fits: &(dyn Fn(&T) -> Result<(), String> + Sync),
    ) -> Result<T, String> {
        let answer: T = (self.standing(file)?).ok_or_else(|| format!("{file} is not here"))?;
        fits(&answer)?;
        let bodies = answer_comments(&answer)?;
        if let Some(call) = answer.calls().first() {
            let id = ConversationId::of(call);
            self.post_conversation(forge, target, (&id.reviewer, &id.assignment))
                .await?;
        }
        let mut restored = self.read(forge, target).await?;
        if let Some(missing) = answer.needs().into_iter().find(|it| !restored.holds(it)) {
            return Err(format!(
                "{file} refers to {missing}, which isn't on {target}"
            ));
        }
        let counts = |restored: &Restored| T::among(restored).get(file).cloned();
        if counts(&restored).is_none_or(|there| answer.extends(&there)) {
            restored.counts(file, &answer)?;
            send(forge, target, &bodies).await?;
            restored = self.read(forge, target).await?;
        }
        let there =
            (counts(&restored).filter(|there| !answer.extends(there))).ok_or_else(|| {
                format!("nothing on {target} shows that {file} was posted: post it again")
            })?;
        if there != answer {
            let about = |it: &T| {
                (
                    it.revisions().to_vec(),
                    it.items().into_iter().cloned().collect::<Vec<_>>(),
                )
            };
            if there.needs() != answer.needs()
                || !there.extends(&answer) && about(&there) != about(&answer)
            {
                return Err(format!("{file} on {target} is about something else"));
            }
            if let Some(call) = answer.calls().first() {
                let here = self.conversed(&ConversationId::of(call))?;
                let here = here.map_or(Ok(None), |it| shown(&it).map(Some));
                let here = here.map_err(|fault| fault.to_string())?;
                let mut conversations = restored.conversations.values();
                if !conversations.any(|it| here.as_ref().is_some_and(|here| here.goes_on_from(it)))
                {
                    return Err(format!(
                        "another machine went on with the conversation of {file}: fetch it first"
                    ));
                }
            }
            self.put(&there, true)?;
        }
        Ok(there)
    }

    /// Post the conversation of `role` on `assignment` on `target` as it stands
    /// now, unless what is there goes on from it.
    ///
    /// # Errors
    /// There is none here, or another machine's went another way. Or the post
    /// isn't confirmed: posting it again is safe.
    pub async fn post_conversation(
        &self,
        forge: &dyn RunForge,
        target: &str,
        (role, assignment): (&Party, &Assignment),
    ) -> Result<(), String> {
        let id = ConversationId::new(&self.place(1), role, assignment);
        let conversation = (self.conversed(&id)?).ok_or_else(|| format!("{id} is not here"))?;
        let file = ConversationFile {
            role: role.clone(),
            assignment: assignment.clone(),
        };
        let now = shown(&conversation).map_err(|fault| fault.to_string())?;
        let there = async || -> Result<Option<Conversation>, String> {
            Ok(self.read(forge, target).await?.conversations.remove(&file))
        };
        if let Some(there) = there().await? {
            if there.goes_on_from(&now) {
                return Ok(());
            }
            if !now.goes_on_from(&there) {
                return Err(format!(
                    "{file} on {target} went on otherwise than the one here"
                ));
            }
        }
        send(forge, target, &conversation_comments(&conversation)?).await?;
        match there().await? {
            Some(there) if there.goes_on_from(&now) => Ok(()),
            _ => Err(format!(
                "nothing on {target} shows that {file} was posted: post it again"
            )),
        }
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

    /// The record that `name` refers to, kept or restored here.
    ///
    /// # Errors
    /// It is not here, or is another one.
    pub fn record<T: Record>(&self, name: &RecordRef) -> Result<T, String> {
        self.refers(&name.place)?;
        let text = text(&self.records()?.join(name.file()))?;
        (name.resolve(&name.to_string(), text.as_deref())).map_err(|fault| fault.to_string())
    }

    fn records(&self) -> Result<PathBuf, String> {
        let dir = self.answers().join("records");
        fs::create_dir_all(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
        Ok(dir)
    }

    async fn read(&self, forge: &dyn RunForge, target: &str) -> Result<Restored, String> {
        let (comments, account) = posts(forge, target).await?;
        Ok(restore(self.subject, self.unit, &comments, &[&account]))
    }

    /// Bring back from `target` every answer, record and conversation that is
    /// not here, and say what was brought, what was here, which comments don't
    /// count, and at the end what no comment holds.
    ///
    /// The work of a call whose answer was never posted is due again, and what
    /// the conversation here didn't take isn't brought. A conversation that goes
    /// on from the one here takes its place.
    ///
    /// # Errors
    /// The comments can't be read, or a file can't be read or written.
    pub async fn fetch(&self, forge: &dyn RunForge, target: &str) -> Result<Vec<String>, String> {
        let (comments, account) = posts(forge, target).await?;
        let of = |unit: &Unit| restore(self.subject, unit, &comments, &[&account]);
        let restored = of(self.unit);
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
                let answer = of(&call.id.place.unit).text(&call.id);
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
pub(super) fn untaken(root: &Path, calls: &[CallId]) -> Result<Option<String>, String> {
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
