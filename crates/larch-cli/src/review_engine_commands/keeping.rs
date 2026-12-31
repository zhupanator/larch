//! A review's evidence on disk and in comments (#9550): each reviewer's own
//! answer and conversation, by its id.
//!
//! An answer is kept once, from the one attempt that the conversation holds
//! for the work's. Posted, the first comment of it that counts is everyone's:
//! a machine that finds another one there takes that. The same post twice does
//! no harm, so a post whose outcome nobody knows is simply made again.

use super::{
    discussing::positions_file,
    driving::{CONVERSATION, Ended, Work, drive, keep, load, restored_file, save, text},
};
use crate::{
    implement_epic_commands::round_files::{comments_of, run_account},
    run_and_debug_commands::review::held_in_turn,
};
use larch_core::{
    implement_epic::{
        forge::{FailureKind, RunForge},
        rounds::IdComment,
    },
    review_engine::{
        call::{CallId, Duty},
        conversation::{Conversation, ConversationId, Launch, review_of},
        evidence::{AnswerFile, unit_name},
        posted::{
            Answer, ConversationFile, Restored, answer_comment, answer_file, conversation_comment,
            public, read_answer, restore, shown,
        },
        record::{Record as _, write},
        subject::{Assignment, Party, Place, Revision, Unit},
    },
};
use std::{
    fs,
    path::{Path, PathBuf},
};

/// What no comment holds of a review.
const ONLY_LOCAL: &str = "only on the machine that ran it: the programs' replies, output and own \
    sessions, the files staged for each call, and what each call was bound to";

/// Where the evidence of one review is.
pub struct Keeper<'a> {
    /// The directory of the run's reviews.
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
        let review = review_of(&self.place(1));
        [&unit_name(&review.unit), role.as_str(), assignment.as_str()]
            .iter()
            .fold(self.root.to_owned(), |path, part| path.join(part))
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
            Duty::Search | Duty::Sort | Duty::Join | Duty::Check => {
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

    /// Have `work` answered as [`drive`] does it, about `revisions`, and keep
    /// the answer. One that is kept already, restored ones included, is given
    /// again and calls nobody.
    ///
    /// # Errors
    /// As [`drive`], and an answer about other revisions, or one that differs
    /// from the one kept.
    pub fn answer<T: Answer>(
        &self,
        work: &Work<'_, T>,
        revisions: &[Revision],
        launch: &mut dyn FnMut(&Launch, &Path) -> Result<super::driving::Brought, String>,
    ) -> Result<Ended<T>, String> {
        let call = work.call;
        if call.place != self.place(call.place.round) {
            return Err(format!("{call} is of another review"));
        }
        // Whoever answered for the role, the conversation says.
        let conversation = self.conversed(&ConversationId::of(call))?;
        let by = (conversation.as_ref())
            .and_then(|it| it.answered_by(call))
            .unwrap_or(call);
        let fits = |answer: &T| {
            if answer.revisions() == revisions {
                Ok(())
            } else {
                Err(format!("{} was given about other revisions", answer.file()))
            }
        };
        if let Some(answer) = self.kept::<T>(&AnswerFile::of(by))? {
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

    /// Keep `answer`, which is in its public form already.
    fn keep<T: Answer>(&self, answer: &T) -> Result<(), String> {
        let file = answer.file();
        let (dir, name) = self.at(&file);
        fs::create_dir_all(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
        let _held = held_in_turn(&dir)?;
        match self.kept::<T>(&file)? {
            Some(before) if before == *answer => Ok(()),
            Some(_) => Err(format!("{file} holds another answer already")),
            None => {
                if public(answer).map_err(|fault| fault.to_string())? != *answer {
                    return Err(format!("{file} is not in its public form"));
                }
                keep(&dir, &name, write(answer)?.as_bytes())
            }
        }
    }

    fn conversed(&self, id: &ConversationId) -> Result<Option<Conversation>, String> {
        let dir = self.conversation(&id.reviewer, &id.assignment);
        load(&dir, CONVERSATION, id)
    }

    /// Post `answer` on `target`, the review's pull request or issue, and give
    /// the one that counts there: another machine may have posted first, and
    /// then that one is kept here too. Its conversation is posted before it,
    /// which tells whose answer came too late.
    ///
    /// # Errors
    /// The post isn't confirmed, and may be there: posting it again is safe.
    pub async fn post<T: Answer>(
        &self,
        forge: &dyn RunForge,
        target: &str,
        answer: &T,
    ) -> Result<T, String> {
        let file = answer.file();
        let body = answer_comment(answer)?;
        let role = file.stands_for.as_ref().unwrap_or(&file.reviewer);
        let id = ConversationId::new(&self.place(file.round), role, &file.assignment);
        if self.conversed(&id)?.is_some() {
            self.post_conversation(forge, target, (role, &file.assignment))
                .await?;
        }
        let counting = async || -> Result<Option<T>, String> {
            let restored = self.read(forge, target).await?;
            Ok(T::among(&restored).get(&file).cloned())
        };
        let mut there = counting().await?;
        if there.is_none() {
            send(forge, target, &body).await?;
            there = counting().await?;
        }
        let there = there.ok_or_else(|| {
            format!("nothing on {target} shows that {file} was posted: post it again")
        })?;
        if there != *answer {
            let (dir, name) = self.at(&file);
            let _held = held_in_turn(&dir)?;
            keep(&dir, &name, write(&there)?.as_bytes())?;
        }
        Ok(there)
    }

    /// Post the conversation of `role` on `assignment` on `target` as it stands
    /// now, unless the last one there is the same.
    ///
    /// # Errors
    /// There is none here, or the post failed: posting it again is safe.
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
        if self.read(forge, target).await?.conversations.get(&file) == Some(&now) {
            return Ok(());
        }
        send(forge, target, &conversation_comment(&conversation)?).await
    }

    async fn read(&self, forge: &dyn RunForge, target: &str) -> Result<Restored, String> {
        let (comments, account) = posts(forge, target).await?;
        Ok(restore(self.subject, self.unit, &comments, &[&account]))
    }

    /// Bring back from `target` every answer and conversation that is not here,
    /// and say what was brought, what was here, which comments don't count, and
    /// at the end what no comment holds.
    /// A call whose answer was never posted comes back as a failed attempt.
    ///
    /// # Errors
    /// The comments can't be read, or a file can't be read or written.
    pub async fn fetch(&self, forge: &dyn RunForge, target: &str) -> Result<Vec<String>, String> {
        let (comments, account) = posts(forge, target).await?;
        let restored = restore(self.subject, self.unit, &comments, &[&account]);
        let posted = |call: &CallId| {
            answer_file(call).map(|file| {
                restore(self.subject, &call.place.unit, &comments, &[&account]).text(&file)
            })
        };
        let mut lines = restored.skipped.clone();
        self.bring(&restored.findings, &mut lines)?;
        self.bring(&restored.checks, &mut lines)?;
        self.bring(&restored.positions, &mut lines)?;
        for (file, conversation) in &restored.conversations {
            let dir = self.conversation(&file.role, &file.assignment);
            fs::create_dir_all(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
            let _held = held_in_turn(&dir)?;
            if self.conversed(&conversation.id())?.is_some() {
                lines.push(format!("kept {file}"));
            } else {
                let mut conversation = conversation.clone();
                // A judge's decisions are in the round's claims.
                conversation.lose_answers(|call| posted(call) != Some(None));
                for call in conversation.calls.iter().filter(|call| call.answered()) {
                    if let Some(answer) = posted(&call.id).flatten() {
                        keep(&dir, &restored_file(&call.id), answer.as_bytes())?;
                    }
                }
                save(&dir, CONVERSATION, &conversation)?;
                lines.push(format!("fetched {file}"));
            }
        }
        lines.push(ONLY_LOCAL.to_owned());
        Ok(lines)
    }

    fn bring<T: Answer>(
        &self,
        answers: &std::collections::BTreeMap<AnswerFile, T>,
        lines: &mut Vec<String>,
    ) -> Result<(), String> {
        for (file, answer) in answers {
            if self.kept::<T>(file)?.is_some() {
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

/// Post `body`. An outcome that nobody knows is no failure here: whoever reads
/// the comments next sees whether it is there.
async fn send(forge: &dyn RunForge, target: &str, body: &str) -> Result<(), String> {
    match forge.post_comment(target, body).await {
        Ok(_) => Ok(()),
        Err(failure) if matches!(failure.kind, FailureKind::Timeout | FailureKind::Other) => Ok(()),
        Err(failure) => Err(format!("{target}: {failure}")),
    }
}
