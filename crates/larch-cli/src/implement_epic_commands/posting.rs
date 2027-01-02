//! The outcome of each round file's post (#9525). A post is saved before it is
//! sent, in the step directory's `posting/<file>/record.json`, which a
//! continuation carries, so that one whose answer was lost is looked for among
//! the PR's comments and never sent again without the operator's word.

use super::{
    Outcome, RoundPostArgs, Run, Verb,
    binding::{Pace, with_forge},
    publishing::{Destination, establish},
    recovering::answered_question,
    round_files::{
        RoundLock, comments_of, is_carried, lock_seconds, names_in, run_account, write_durable,
    },
    steps::settle_two,
    waitlist::ask_once,
};
use larch_core::{
    hex_lower,
    implement_epic::{
        forge::{FailureKind, RunForge},
        operator_answers::{Occurrence, POST_AGAIN, says_post_again},
        panel_answer::key_mark,
        panel_sessions::{self, Writer},
        protocol,
        publishing::Kind,
        read_optional,
        rounds::{self, IdComment},
        table::WaitingRow,
    },
    private_key_line, redact_issue_text_outbound,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::{collections::BTreeSet, fmt, fs, io::ErrorKind, path::Path, time::Duration};

/// The step's directory of the records, one directory a file.
pub(super) const DIR: &str = "posting";
const RECORD: &str = "record.json";
/// How [`Unposted::Pending`] tells of its question.
pub(super) const PENDING: &str = "pending: ";
/// The start of the name of the file beside a reviewer's answer that says it
/// is still to be posted. Where the answer can be written, it can be too.
const OWED: &str = "owed-";

/// The exit of a command whose post is not confirmed.
pub(super) const UNCONFIRMED_EXIT: u8 = 5;

/// The wait before the comments are read a second time.
const PAUSE: Duration = Duration::from_secs(if cfg!(test) { 0 } else { 3 });

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
enum State {
    /// Sent, or about to be: nothing says yet whether it is there.
    Unknown,
    /// The forge refused it, so it is not there.
    Refused,
    Posted,
}

/// One posting of a file: a later one of the same text is another.
#[derive(Clone, Debug, Deserialize, Serialize)]
struct Posting {
    step: String,
    pr: String,
    /// The login it is posted as.
    account: String,
    file: String,
    occurrence: usize,
    /// The SHA-256 of `body`.
    digest: String,
    /// The SHA-256 of the local file's text, which no rule of redaction changes;
    /// of the text of the comment that counts in its place, once there is one.
    source: String,
    state: State,
    /// How often it was sent.
    sends: u32,
    /// The confirmed comment, or the one that counts in its place.
    comment: Option<String>,
    /// The account's comments of the file that were there before it.
    before: Vec<String>,
    /// The comment as sent, redacted; empty once it is confirmed.
    body: String,
}

/// Why a post is not confirmed.
#[derive(Debug)]
pub(super) enum Unposted {
    /// Nothing shows whether it is there: the question for the operator.
    Pending(String),
    /// Not posted, or not known to be: running it again is safe.
    Failed(String),
}

impl From<String> for Unposted {
    fn from(why: String) -> Self {
        Self::Failed(why)
    }
}

impl fmt::Display for Unposted {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Pending(question) => write!(formatter, "{PENDING}{question}"),
            Self::Failed(why) => formatter.write_str(why),
        }
    }
}

/// How a post is confirmed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Confirmed {
    Posted,
    There,
    /// It was, and no comment of the PR is it any more: a person deleted it.
    Gone,
}

/// Whether a comment of the PR stands for the post `kept`, its public text,
/// among the comments, by the account; also one that differs only as another
/// rule of redaction would have it, when told that no record says otherwise.
pub(super) type There<'a> =
    &'a (dyn Fn(Option<&str>, &[IdComment], &str, bool) -> Result<bool, String> + Sync);

fn digest(text: &str) -> String {
    hex_lower(&Sha256::digest(text.as_bytes()))
}

fn public(text: &str) -> String {
    redact_issue_text_outbound(text).unwrap_or_else(|_| text.to_owned())
}

/// `account`'s comments of `file` among `comments`, the first posted first.
fn of_file<'a>(
    step: &str,
    file: &str,
    account: &str,
    comments: &'a [IdComment],
) -> Vec<&'a IdComment> {
    let mut own: Vec<(usize, &IdComment)> = comments
        .iter()
        .enumerate()
        .filter(|(_, comment)| comment.author == account)
        .filter(|(_, comment)| {
            rounds::parse_comment(step, &comment.body).is_some_and(|(name, _)| name == file)
        })
        .collect();
    own.sort_by_key(|(index, comment)| rounds::order_key(*index, &comment.id));
    own.into_iter().map(|(_, comment)| comment).collect()
}

fn ids(comments: &[&IdComment]) -> Vec<String> {
    comments.iter().map(|comment| comment.id.clone()).collect()
}

/// Whether `file` is a reviewer's or a round's record: the comment of it that
/// counts takes the place of any other, whatever its text.
fn gives_way(file: &str) -> bool {
    by_review_cli(file) || matches!(Kind::of(file), Some(Kind::Session))
}

/// Whether only `review-cli` posts `file`: a reviewer's answer or vote, or a
/// round's record or sorting.
fn by_review_cli(file: &str) -> bool {
    match Kind::of(file) {
        Some(Kind::Reviewer(..) | Kind::Inputs(_) | Kind::Sort(_)) => true,
        Some(Kind::Vote(..)) => !file.ends_with("-owner.md"),
        _ => false,
    }
}

/// Whether `why` is the question about a post that is not confirmed.
pub(super) fn asks(why: &str) -> bool {
    why.trim_start().starts_with("Whether ")
        && why.contains(" is unknown: posting ")
        && why.contains(", sha256 ")
}

impl Posting {
    /// Whether `comment` is this posting: by its account, as it was sent under
    /// any rules of redaction, and not there before it.
    fn is(&self, comment: &IdComment) -> bool {
        // The file it holds, whatever its line says that it is.
        let held = |body: &str| rounds::parse_comment(&self.step, &public(body));
        let same = |(file, text): (String, String)| {
            held(&self.body)
                .is_some_and(|(own, sent)| own == file && rounds::same_but_redacted(&text, &sent))
        };
        comment.author == self.account
            && !self.before.contains(&comment.id)
            && (digest(&comment.body) == self.digest || held(&comment.body).is_some_and(same))
    }

    /// Make this the post of `own[at]`, one of the account's comments of the
    /// file, those before it there already.
    fn import(&mut self, own: &[&IdComment], at: usize) {
        self.before = ids(&own[..at]);
        self.confirm(Some(own[at].id.clone()));
    }

    /// Refuse a record that is of another post than `file`'s on `to`, or whose
    /// body, sent if the operator allows it, is not the one it names.
    fn check(&self, to: &Destination, file: &str) -> Result<(), String> {
        let marker = rounds::marker(&to.step, file);
        let whole =
            self.body.lines().next() == Some(marker.as_str()) && digest(&self.body) == self.digest;
        if (&self.step, &self.pr, self.file.as_str()) == (&to.step, &to.pr, file)
            && (whole || self.state == State::Posted)
        {
            return Ok(());
        }
        Err(format!(
            "{file} was not posted: its record is not of step {}'s post of it on {}",
            to.step, to.pr
        ))
    }

    /// Confirm a refused post by another comment of the file that counts, so
    /// that it is not owed: whether it was one.
    fn give_way(&mut self, comments: &[IdComment]) -> bool {
        let gives = self.state == State::Refused && gives_way(&self.file);
        if gives {
            let mut chosen = rounds::select(&self.step, comments, &self.account).chosen;
            self.replace(comments, chosen.remove(&self.file));
        }
        gives
    }

    /// Confirm it by the one of `comments` that counts in its place, whose text
    /// is from then on what was posted.
    fn replace(&mut self, comments: &[IdComment], id: Option<String>) {
        let held = comments
            .iter()
            .find(|comment| Some(&comment.id) == id.as_ref())
            .and_then(|comment| rounds::parse_comment(&self.step, &comment.body));
        if let Some((_, text)) = held {
            self.source = digest(&text);
        }
        self.confirm(id);
    }

    fn confirm(&mut self, comment: Option<String>) {
        self.state = State::Posted;
        self.comment = comment;
        self.body.clear();
    }

    /// The operator's question about its `send`th sending.
    fn question(&self, send: u32) -> String {
        format!(
            "Whether {} holds step {}'s {} is unknown: posting {}, send {send}, sha256 {}, is not confirmed, and two whole readings of the PR's comments do not show it. Give the id of its comment, or answer `{POST_AGAIN}` to allow one more post, which may be a duplicate. After any other answer nothing is posted and the step stays held.",
            self.pr, self.step, self.file, self.occurrence, self.digest
        )
    }

    fn pending(&self) -> Unposted {
        Unposted::Pending(self.question(self.sends))
    }
}

fn read(dir: &Path, file: &str) -> Result<Vec<Posting>, String> {
    let path = dir.join(DIR).join(file).join(RECORD);
    let text = read_optional(&path)?;
    text.map_or_else(
        || Ok(Vec::new()),
        |text| {
            serde_json::from_str(&text).map_err(|error| {
                format!(
                    "{}: {error}: what was posted is unknown, so nothing is posted",
                    path.display()
                )
            })
        },
    )
}

fn save(dir: &Path, file: &str, rows: &[Posting]) -> Result<(), String> {
    let text = serde_json::to_string_pretty(rows).map_err(|error| error.to_string())?;
    write_durable(
        dir,
        &format!("{DIR}/{file}/{RECORD}"),
        text.as_bytes(),
        None,
    )
}

/// Hold the posts of `file`, whose records are read and written meanwhile.
fn hold(dir: &Path, file: &str) -> Result<RoundLock, String> {
    let place = dir.join(DIR).join(file);
    fs::create_dir_all(&place).map_err(|error| format!("{}: {error}", place.display()))?;
    RoundLock::take(&place, &format!("post {file}"), lock_seconds()?)
}

/// Look for the unknown `row` in `comments`, then in a second reading: whether
/// it is there, `row` then confirmed. `comments` is left the last reading.
async fn find(
    forge: &dyn RunForge,
    row: &mut Posting,
    comments: &mut Vec<IdComment>,
) -> Result<bool, String> {
    for last in [false, true] {
        if let Some(comment) = comments.iter().find(|comment| row.is(comment)) {
            row.confirm(Some(comment.id.clone()));
            return Ok(true);
        }
        if !last {
            tokio::time::sleep(PAUSE).await;
            *comments = comments_of(forge, std::slice::from_ref(&row.pr)).await?;
        }
    }
    Ok(false)
}

/// Send the posting `at` of `rows`, saved as unknown first, and say how it ended.
async fn send(
    forge: &dyn RunForge,
    dir: &Path,
    rows: &mut [Posting],
    at: usize,
) -> Result<Confirmed, Unposted> {
    let file = rows[at].file.clone();
    // An earlier send of it may have landed: a refusal says it of this one.
    let unsure = rows[at].sends > 0 && rows[at].state == State::Unknown;
    rows[at].state = State::Unknown;
    rows[at].sends += 1;
    save(dir, &file, rows)?;
    let row = &mut rows[at];
    match forge.post_comment(&row.pr, &row.body).await {
        Ok(id) => row.confirm(Some(id)),
        Err(failure)
            if matches!(
                failure.kind,
                FailureKind::Timeout | FailureKind::Other | FailureKind::StillRunning
            ) =>
        {
            let unknown = |why| format!("the outcome of its post is unknown: {failure}; {why}");
            let mut comments = comments_of(forge, std::slice::from_ref(&row.pr))
                .await
                .map_err(unknown)?;
            if !find(forge, row, &mut comments).await.map_err(unknown)? {
                return Err(row.pending());
            }
        }
        Err(_) if unsure => return Err(row.pending()),
        Err(failure) => {
            row.state = State::Refused;
            save(dir, &file, rows)?;
            return Err(Unposted::Failed(failure.to_string()));
        }
    }
    save(dir, &file, rows)?;
    Ok(Confirmed::Posted)
}

/// Confirm the unknown `row` by its comment. A reviewer's file gives way to the
/// comment of it that counts, unless that one was there before `row` was sent.
///
/// # Errors
/// The operator's question when neither is there.
async fn settle_unknown(
    forge: &dyn RunForge,
    row: &mut Posting,
    comments: &mut Vec<IdComment>,
) -> Result<(), Unposted> {
    if find(forge, row, comments).await? {
        return Ok(());
    }
    let counts = rounds::select(&row.step, comments, &row.account)
        .chosen
        .remove(&row.file)
        .filter(|id| gives_way(&row.file) && !row.before.contains(id));
    if counts.is_none() {
        return Err(row.pending());
    }
    row.replace(comments, counts);
    Ok(())
}

/// Why `content` is not posted as `file`, and the way on, when it has a private
/// key's BEGIN mark (#10119).
fn key_refusal(file: &str, content: Option<&str>) -> Option<String> {
    let mark = key_mark(private_key_line(content?)?);
    let on = if by_review_cli(file) {
        "make the same `review-cli` call again, which asks its reviewer again"
    } else {
        "write it in words, such as `a private key's BEGIN mark`, and post the file again"
    };
    Some(format!("{file} was not posted: its {mark}: {on}"))
}

/// Refuse the comment `body` of a key with no END, whose redaction drops the
/// end of the comment: one that an older larch posted is there and is no file.
fn refuse_cut(step: &str, body: Option<&str>, refusal: Option<&str>) -> Result<(), String> {
    match (body, refusal) {
        (Some(body), Some(why)) if rounds::parse_comment(step, body).is_none() => {
            Err(why.to_owned())
        }
        _ => Ok(()),
    }
}

/// The comment of `content` as `file` in its public form, and the digest of
/// `content`; `refusal` says why there is none when its redaction fails.
fn compose(
    to: &Destination,
    file: &str,
    what: Option<&str>,
    content: Result<&str, String>,
    refusal: Option<&str>,
) -> Result<(String, String), String> {
    let content = content?;
    let what = what.map_or_else(|| to.describe(file, content), str::to_owned);
    let body = rounds::compose_protocol_two_comment(&to.step, file, &what, content)?;
    let body = redact_issue_text_outbound(&body)
        .map_err(|error| refusal.map_or_else(|| error.to_string(), str::to_owned))?;
    Ok((body, digest(content)))
}

/// Post `content` as `file` on `to`'s PR once: what is there already, by
/// `there` or by the records, is not posted again, and an earlier post of the
/// file whose outcome is unknown is settled first. `content` may say why it
/// can't be posted, which matters only when it would be.
pub(super) async fn publish(
    forge: &dyn RunForge,
    to: &Destination,
    file: &str,
    what: Option<&str>,
    content: Result<&str, String>,
    there: There<'_>,
) -> Result<Confirmed, Unposted> {
    let (step, pr) = (to.step.as_str(), to.pr.as_str());
    let refusal = key_refusal(file, content.as_deref().ok());
    let composed = compose(to, file, what, content, refusal.as_deref());
    let _lock = hold(&to.dir, file)?;
    let account = run_account(forge).await?;
    let mut rows = read(&to.dir, file)?;
    let ours = |row: &Posting| row.pr == pr && row.account == account;
    let last = rows.iter().rposition(ours);
    let mut comments = comments_of(forge, &[pr.to_owned()])
        .await
        .map_err(|why| format!("what the PR holds is unknown: {why}"))?;
    let kept = composed.as_ref().ok().map(|(body, _)| body.as_str());
    if let Some(at) = last.filter(|at| rows[*at].state == State::Unknown) {
        settle_unknown(forge, &mut rows[at], &mut comments).await?;
        save(&to.dir, file, &rows)?;
        // A successor's copy may not be posted, and its post is confirmed.
        if kept.is_none() {
            return Ok(Confirmed::There);
        }
    }
    refuse_cut(step, kept, refusal.as_deref())?;
    let source = composed.as_ref().ok().map(|(_, source)| source);
    let redacted = last.is_none_or(|at| Some(&rows[at].source) == source);
    let stands = there(kept, &comments, &account, redacted)?;
    if stands && kept.is_none() {
        return Ok(Confirmed::There);
    }
    let (body, source) = composed?;
    let mut row = Posting {
        step: step.to_owned(),
        pr: pr.to_owned(),
        account: account.clone(),
        file: file.to_owned(),
        occurrence: rows.len() + 1,
        digest: digest(&body),
        source,
        state: State::Unknown,
        sends: 0,
        comment: None,
        before: Vec::new(),
        body,
    };
    let latest = rounds::latest_counts(file) || rounds::triage_round(file).is_some();
    let own = of_file(step, file, &account, &comments);
    // One an earlier larch posted has no record yet, and may be redacted by
    // another rule: it is the post all the same.
    let from = if latest && !stands {
        own.len().saturating_sub(1)
    } else {
        0
    };
    let found = own[from..].iter().rposition(|comment| row.is(comment));
    if stands || last.is_none() && found.is_some() {
        if let Some(at) = found.map(|at| from + at)
            && !rows
                .iter()
                .any(|row| row.comment.as_ref() == Some(&own[at].id))
        {
            row.import(&own, at);
            rows.push(row);
            save(&to.dir, file, &rows)?;
        } else if last.is_some_and(|at| rows[at].give_way(&comments)) {
            save(&to.dir, file, &rows)?;
        }
        return Ok(Confirmed::There);
    }
    row.before = ids(&own);
    let confirmed = |had: &Posting| {
        let newer = |id: &String| !had.before.contains(id) && had.comment.as_ref() != Some(id);
        ours(had)
            && had.state == State::Posted
            && had.source == row.source
            && !(latest && row.before.iter().any(newer))
    };
    let from = if latest {
        last.unwrap_or(rows.len())
    } else {
        0
    };
    if let Some(had) = rows[from..].iter().rfind(|had| confirmed(had)) {
        let shown = comments
            .iter()
            .any(|comment| had.comment.as_ref() == Some(&comment.id));
        return Ok(if shown {
            Confirmed::There
        } else {
            Confirmed::Gone
        });
    }
    if let Some(why) = refusal {
        return Err(why.into());
    }
    let refused = last
        .filter(|at| rows[*at].state == State::Refused && rows[*at].source == row.source)
        .inspect(|at| rows[*at].before.clone_from(&row.before));
    let at = refused.unwrap_or_else(|| {
        rows.push(row);
        rows.len() - 1
    });
    send(forge, &to.dir, &mut rows, at).await
}

/// The files of the step in `dir` whose last post is not confirmed.
///
/// # Errors
/// Names a record that can't be read.
pub(super) fn open_posts(dir: &Path) -> Result<Vec<String>, String> {
    let mut open = Vec::new();
    for name in names_in(&dir.join(DIR))? {
        let rows = read(dir, &name)?;
        if rows.last().is_some_and(|row| row.state != State::Posted) {
            open.push(name);
        }
    }
    Ok(open)
}

/// The answers among the step's `files` in `dir` that are owed to the PR.
///
/// # Errors
/// Names a record that can't be read.
fn owing<'a>(dir: &Path, files: &'a [String]) -> Result<BTreeSet<&'a str>, String> {
    let mut owing: BTreeSet<&str> = files
        .iter()
        .filter_map(|name| name.strip_prefix(OWED))
        .collect();
    for name in files {
        if let Some(file) = panel_sessions::written_answer(name)
            && owed_by_record(dir, file)?.is_some()
        {
            owing.insert(file);
        }
    }
    Ok(owing)
}

/// The files of the step in `dir` that no record shows to be on its PR as they
/// are: those of [`open_posts`], the answers owed, and each round file with no
/// post or changed since its last one.
///
/// # Errors
/// Names a record or a round file that can't be read.
pub(super) fn unposted(dir: &Path) -> Result<Vec<String>, String> {
    let files = names_in(dir)?;
    let mut left: BTreeSet<String> = open_posts(dir)?.into_iter().collect();
    left.extend(owing(dir, &files)?.into_iter().map(str::to_owned));
    for name in files.iter().filter(|name| Kind::of(name).is_some()) {
        if let Some(text) = read_optional(&dir.join(name))?
            && confirmed(dir, name, &text)? != Some(true)
        {
            left.insert(name.clone());
        }
    }
    Ok(left.into_iter().collect())
}

/// A step's last post of a file, whose outcome is unknown.
pub(super) struct UnknownPost {
    pub file: String,
    pub pr: String,
    /// What looks for it, and posts it again only by the operator's word.
    pub again: &'static str,
}

/// What asks again for the outcome of the post of `file`.
fn again(file: &str) -> &'static str {
    if by_review_cli(file) {
        "make the same `review-cli` call again"
    } else {
        "run `round-post` for it again"
    }
}

/// The posts of the step in `dir` whose outcome is unknown.
///
/// # Errors
/// Names a record that can't be read.
pub(super) fn unknown_posts(dir: &Path) -> Result<Vec<UnknownPost>, String> {
    let mut unknown = Vec::new();
    for file in names_in(&dir.join(DIR))? {
        if let Some(row) = read(dir, &file)?.pop()
            && row.state == State::Unknown
        {
            let again = again(&file);
            unknown.push(UnknownPost {
                file,
                pr: row.pr,
                again,
            });
        }
    }
    Ok(unknown)
}

/// Whether nothing says yet if the last post of `file` is there.
///
/// # Errors
/// Names a record that can't be read.
pub(super) fn is_unknown(dir: &Path, file: &str) -> Result<bool, String> {
    let rows = read(dir, file)?;
    Ok(rows.last().is_some_and(|row| row.state == State::Unknown))
}

/// Whether the last post of `file` is confirmed; `None` with no post recorded,
/// or one confirmed of another text than `text`.
///
/// # Errors
/// Names a record that can't be read.
pub(super) fn confirmed(dir: &Path, file: &str, text: &str) -> Result<Option<bool>, String> {
    let rows = read(dir, file)?;
    Ok(rows.last().and_then(|row| match row.state {
        State::Posted => (row.source == digest(text)).then_some(true),
        State::Unknown | State::Refused => Some(false),
    }))
}

/// Why a round of the step in `dir` can't go on: a file whose last post is
/// unknown, or was refused while this run's own file is still there, or an
/// answer that is still to be posted. A Codex total and a session file no
/// comment has hold nothing up.
///
/// # Errors
/// Names a record that can't be read.
pub(super) fn unconfirmed(dir: &Path) -> Result<Option<String>, String> {
    let files = names_in(dir)?;
    let owing = owing(dir, &files)?;
    let posts = names_in(&dir.join(DIR))?;
    let names: BTreeSet<&str> = posts
        .iter()
        .map(String::as_str)
        .filter(|name| !name.starts_with("usage-"))
        .chain(owing.iter().copied())
        .collect();
    for name in names {
        let state = read(dir, name)?.last().map(|row| row.state);
        let answer = dir.join(name).is_file() && owing.contains(name);
        let owed = match state {
            Some(State::Unknown) => true,
            Some(State::Refused) => {
                !name.starts_with("session-") && dir.join(name).is_file() && !is_carried(dir, name)?
            }
            _ => false,
        };
        if owed || answer {
            return Ok(Some(format!(
                "the post of {name} is not confirmed: {}",
                again(name)
            )));
        }
    }
    Ok(None)
}

/// `round-post --answered <q> --comment <id>|--again`: settle a pending post by
/// the operator's recorded answer to its question. The comment is verified; the
/// post an answer of [`POST_AGAIN`] allows is sent once, whatever comes of it.
pub(super) fn resolve(args: &RoundPostArgs, question: &str, pr: &str) -> Verb {
    if args.comment.is_none() && !args.again {
        return Err("--answered needs --comment <id> or --again".to_owned());
    }
    let file = &args.file;
    // The name makes a path below.
    let kind = Kind::of(file)
        .ok_or_else(|| format!("{file} was not posted: its name is no public round file's"))?;
    let run = Run::open(&args.run)?;
    let (waiting, asked, answer) = answered_question(&run, question)?;
    let id = args.comment.as_deref();
    if args.again && !says_post_again(&answer) {
        return Err(format!(
            "{file} was not posted: the operator's answer to {question} is not `{POST_AGAIN}`"
        ));
    }
    let ended = post_again(&run, (&args.step, file, pr), kind, (question, &asked), id)?;
    settled(&run, (pr, file), &waiting, ended)
}

/// Post the unknown post that `row` asks about once more without an answer (#10679), if
/// two whole readings don't show it: a second comment harms nothing, and the next question
/// is not settled like this.
///
/// # Errors
/// As [`resolve`].
pub(super) fn settle_alone(run: &Run, row: &WaitingRow) -> Result<(), String> {
    let unread = || format!("{} names no post", row.reference);
    let (pr, rest) = row
        .why
        .trim_start()
        .strip_prefix("Whether ")
        .and_then(|rest| rest.split_once(" holds step "))
        .ok_or_else(unread)?;
    let (step, rest) = rest.split_once("'s ").ok_or_else(unread)?;
    let (file, _) = rest.split_once(" is unknown: ").ok_or_else(unread)?;
    let kind = Kind::of(file).ok_or_else(unread)?;
    let dir = super::lifting::loop_dir(run).ok_or("the run is no loop's")?;
    let asked = super::issuing::occurrence(&dir, Some(&run.dir), row)?;
    let ended = post_again(run, (step, file, pr), kind, (&row.reference, &asked), None)?;
    settled(run, (pr, file), row, ended).map(drop)
}

/// The number of the sending that the question `why` is about.
pub(super) fn sent(why: &str) -> Option<u32> {
    let (_, rest) = why.split_once(", send ")?;
    rest.split_once(',')?.0.parse().ok()
}

/// Settle the post of `file` that the `question` asks about by its comment `id`, by one
/// that is there, or by one more sending: the next question where that is unknown again.
fn post_again(
    run: &Run,
    (step, file, pr): (&str, &str, &str),
    kind: Kind,
    (question, asked): (&str, &Occurrence),
    id: Option<&str>,
) -> Result<Result<Confirmed, String>, String> {
    with_forge(&run.epic(), async |forge, _| {
        let to = establish(forge, run, step, pr, kind.round()).await?;
        let _lock = hold(&to.dir, file)?;
        let mut rows = read(&to.dir, file)?;
        let of_question =
            |row: &Posting| (1..=row.sends).find(|send| asked.worded(&row.question(*send)));
        let (at, sent) = rows
            .iter()
            .enumerate()
            .find_map(|(at, row)| of_question(row).map(|sent| (at, sent)))
            .ok_or_else(|| format!("{question} does not ask about a post of {file} on {pr}"))?;
        rows[at].check(&to, file)?;
        if rows[at].state == State::Posted {
            return Ok(Ok(Confirmed::There));
        }
        if run_account(forge).await? != rows[at].account {
            return Err(format!("{file} was posted as {}", rows[at].account));
        }
        let mut comments = comments_of(forge, &[pr.to_owned()]).await?;
        if let Some(id) = id {
            let row = &mut rows[at];
            let named = comments.iter().find(|comment| comment.id == id);
            if !named.is_some_and(|comment| row.is(comment)) {
                return Err(format!("comment {id} of {pr} is not that post of {file}"));
            }
            row.confirm(Some(id.to_owned()));
        } else if !find(forge, &mut rows[at], &mut comments).await? {
            // The answer allows the send after the one it was asked about,
            // which leaves the earlier ones unknown unless it lands.
            if sent == rows[at].sends
                && let Ok(posted) = send(forge, &to.dir, &mut rows, at).await
            {
                return Ok(Ok(posted));
            }
            return Ok(Err(rows[at].question(rows[at].sends)));
        }
        save(&to.dir, file, &rows)?;
        Ok(Ok(Confirmed::There))
    })
}

/// Take the question `waiting` off the list, now that its post `ended`.
fn settled(
    run: &Run,
    (pr, file): (&str, &str),
    waiting: &WaitingRow,
    ended: Result<Confirmed, String>,
) -> Verb {
    // The next question is there before this one goes, so the step stays held.
    let outcome = match ended {
        Ok(Confirmed::Posted) => Outcome::ok(vec![format!("posted {pr} {file}")]),
        Ok(_) => Outcome::ok(vec![format!("there {pr} {file}")]),
        Err(next) => {
            let next = ask_once(run, &waiting.holds, &next)?;
            let line = format!("pending {pr} {file} asked {next}");
            Outcome::with_code(vec![line], UNCONFIRMED_EXIT)
        }
    };
    let why = protocol::decides_alone(run.protocol()?).then_some("larch settled the post itself");
    settle_two(run, &waiting.reference, None, why, &Pace::real())?;
    Ok(outcome)
}

/// Save comment `id` among `comments` as the post of `file`, which `round-adopt`
/// found or made its text: an unknown post is that one.
///
/// # Errors
/// Names a record that can't be read or written.
pub(super) fn adopted(
    to: &Destination,
    file: &str,
    account: &str,
    comments: &[IdComment],
    id: &str,
) -> Result<(), String> {
    let _lock = hold(&to.dir, file)?;
    let source = digest(&to.local(file)?);
    let mut rows = read(&to.dir, file)?;
    let ours = |row: &Posting| row.pr == to.pr && row.account == account;
    let had = rows
        .iter()
        .rposition(ours)
        .filter(|at| rows[*at].state == State::Unknown)
        .or_else(|| {
            rows.iter()
                .rposition(|row| ours(row) && row.comment.as_deref() == Some(id))
        });
    if let Some(at) = had {
        rows[at].confirm(Some(id.to_owned()));
        rows[at].source = source;
    } else {
        let own = of_file(&to.step, file, account, comments);
        let at = own
            .iter()
            .position(|comment| comment.id == id)
            .ok_or_else(|| format!("comment {id} is none of {file}"))?;
        let mut row = Posting {
            step: to.step.clone(),
            pr: to.pr.clone(),
            account: account.to_owned(),
            file: file.to_owned(),
            occurrence: rows.len() + 1,
            digest: digest(&own[at].body),
            source,
            state: State::Unknown,
            sends: 0,
            comment: None,
            before: Vec::new(),
            body: String::new(),
        };
        row.import(&own, at);
        rows.push(row);
    }
    save(&to.dir, file, &rows)?;
    paid(&to.dir, file)
}

/// The name of the file [`owe`] saves for the answer `file`.
pub(super) fn owed_file(file: &str) -> String {
    format!("{OWED}{file}")
}

/// Save that the answer `file`, by `writer`, is to be on the PR and is not
/// known to be (#9525). A continuation carries this, and not the writer record.
/// Where it can't be written, the writer record says it instead.
///
/// # Errors
/// Names the file that could not be written.
pub(super) fn owe(dir: &Path, file: &str, writer: Option<&Writer>) -> Result<(), String> {
    let text = writer.map_or_else(|| "-\n".to_owned(), Writer::text);
    write_durable(dir, &owed_file(file), text.as_bytes(), None)
}

/// The writer of `file` when its writer record says that it is owed, as it
/// does where [`owe`] failed.
///
/// # Errors
/// Names a record that can't be read.
pub(super) fn owed_by_record(dir: &Path, file: &str) -> Result<Option<Writer>, String> {
    let text = read_optional(&dir.join(panel_sessions::writer_file(file)))?;
    Ok(text.as_deref().and_then(Writer::parse_owing))
}

/// What [`owe`] saved of `file`, as written; `None` when nothing is owed. A
/// writer record that says it comes first: what [`owe`] left there is older.
///
/// # Errors
/// Names a file that can't be read.
pub(super) fn owed(dir: &Path, file: &str) -> Result<Option<String>, String> {
    if let Some(writer) = owed_by_record(dir, file)? {
        return Ok(Some(writer.text()));
    }
    read_optional(&dir.join(owed_file(file)))
}

/// Whether the answer `file` of `text` has a private key's BEGIN mark and is
/// owed, or may be: only its own call goes on with it, by another answer
/// (#10119).
pub(super) fn owes_key(dir: &Path, file: &str, text: &str) -> bool {
    private_key_line(text).is_some() && !matches!(owed(dir, file), Ok(None))
}

/// End what [`owe`] or the writer record saved: the PR has `file`, or it was
/// set aside.
///
/// # Errors
/// Names a file that can't be removed or written.
pub(super) fn paid(dir: &Path, file: &str) -> Result<(), String> {
    let path = dir.join(owed_file(file));
    if let Err(error) = fs::remove_file(&path)
        && error.kind() != ErrorKind::NotFound
    {
        return Err(format!("{}: {error}", path.display()));
    }
    owed_by_record(dir, file)?.map_or(Ok(()), |writer| {
        let record = panel_sessions::writer_file(file);
        write_durable(dir, &record, writer.text().as_bytes(), None)
    })
}
