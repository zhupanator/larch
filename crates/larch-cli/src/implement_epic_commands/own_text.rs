//! `own-text`: the owner of a repair step replaces what a landed PR of the epic says of
//! itself, where a settled finding is about it (#10685). The rules are in
//! [`larch_core::implement_epic::own_text`].
//!
//! Each text before and after is in one private file of the epic, beside the records of
//! its review. A write is kept there before it goes to the forge, and the next call
//! finds out by the forge whether it came there.

use super::{
    Outcome, OwnTextArgs, Run, Verb, binding::with_forge, epic_snapshot::folder,
    fell_short::of_repaired, landed, named_step, read_file, recording::RecordLock, relocating,
    repair_children::has_private, round_files::write_durable,
};
use larch_core::{
    implement_epic::{
        epic_snapshot::file_name,
        forge::{Account, ChangeText, RunForge},
        grand_review::Finding,
        own_text::{Entry, Named, State, Texts, Why, check, mentions, names, parse, same, whole},
        protocol,
        resolution::Operation,
        table::Step,
    },
    read_optional_text,
    review_engine::subject::EvidenceKind,
};
use std::{
    fs,
    path::{Path, PathBuf},
};

/// The epic's record of the texts.
const RECORD: &str = "own-texts.json";
/// What the owner does with a text that it was given, and with one that larch replaces not.
const TEXTS: &str = "how: write each new text to a file in the form of the one given, with larch's own comments unchanged, and run this again with `--pr <PR> --text <file>`. For one in which nothing has to change run it with `--left <PR>`. What is `left` stays";
const ISSUES: &str = "issues: larch replaces no text of an issue and no comment. For a finding about one run this again with `--left <PR or issue>`";
/// The folder in a step's directory with each text that it may replace.
const SHOWN: &str = "own-text";

/// The folder of the record: that of the records of the epic's review.
fn place(run: &Run) -> Result<PathBuf, String> {
    let folder = folder(run);
    let place = folder
        .parent()
        .ok_or("the review's records have no place")?;
    Ok(place.to_path_buf())
}

fn texts(run: &Run) -> Result<Texts, String> {
    let path = place(run)?.join(RECORD);
    let Some(text) = read_optional_text(&path)? else {
        return Ok(Texts::default());
    };
    let texts: Texts =
        serde_json::from_str(&text).map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(texts.renamed(&relocating::moves(run)?))
}

/// Whether `step` had texts to repair here, and is over with them and so with each
/// finding that it repairs.
///
/// # Errors
/// A record can't be read.
pub(super) fn is_over(run: &Run, step: &Step) -> Result<bool, String> {
    let texts = texts(run)?;
    Ok(!texts.of(&step.name).is_empty() && texts.is_over(&step.name, &named(run, step)?))
}

/// The PRs of which `step` replaced what they say, or may have: a write that was cut off
/// can have come there.
///
/// # Errors
/// The record can't be read.
pub(super) fn replaced(run: &Run, step: &str) -> Result<Vec<String>, String> {
    let texts = texts(run)?;
    let all = texts.entries.iter();
    let own = all
        .filter(|it| it.step == step && matches!(it.state, State::Writing(_) | State::Replaced(_)));
    Ok(own.map(|it| it.pr.clone()).collect())
}

/// What each settled finding that `step` repairs names. An issue, or a comment, counts only
/// where no code or test is in the finding's evidence: else it is the contract, and the
/// code is wrong.
fn named(run: &Run, step: &Step) -> Result<Vec<Named>, String> {
    let of = |it: &Finding| {
        // Nobody knows what one without its words is about.
        let Some(due) = it.told.as_ref().map(|it| &it.due) else {
            return Ok((String::new(), true));
        };
        let mut evidence = due.evidence.iter();
        let of_code = evidence.any(|it| it.kind != EvidenceKind::Contract);
        serde_json::to_string(due).map(|text| (text, of_code))
    };
    let of_operation = |it: &Operation, project: &str| {
        let own = it.targets.iter().filter(|it| it.project == project);
        own.map(|it| of(&it.finding)).collect()
    };
    let all = of_repaired(run, step, |it| vec![of(it)], of_operation)?;
    let moves = relocating::moves(run)?;
    let landed = landed::of_run(run)?.unwrap_or_default();
    let table = run.table()?;
    let mut places: Vec<String> = table
        .steps
        .iter()
        .filter_map(|it| it.issue.clone())
        .collect();
    places.push(run.epic());
    places.extend(landed.landings.iter().map(|it| it.pr.clone()));
    let found = all.into_iter().map(|one| {
        let (text, of_code) = one.map_err(|error| error.to_string())?;
        let prs = landed.landings.iter().map(|it| &it.pr);
        let prs: Vec<String> = prs.filter(|it| names(&text, it, &moves)).cloned().collect();
        let others = places.iter().filter(|it| !of_code && !prs.contains(it));
        let others = others.filter(|it| mentions(&text, it, &moves)).cloned();
        Ok(Named {
            others: others.collect(),
            prs,
        })
    });
    found.collect()
}

/// One call of the verb for its step.
struct Repair<'a> {
    forge: &'a dyn RunForge,
    me: Account,
    step: &'a str,
    place: &'a Path,
    texts: Texts,
}

impl Repair<'_> {
    fn save(&self) -> Result<(), String> {
        let text = serde_json::to_string_pretty(&self.texts).map_err(|error| error.to_string())?;
        write_durable(self.place, RECORD, text.as_bytes(), None)
    }

    fn put(&mut self, pr: &str, before: &ChangeText, state: State) -> Result<(), String> {
        self.texts.put(Entry {
            step: self.step.to_owned(),
            pr: pr.to_owned(),
            before: before.clone(),
            state,
        });
        self.save()
    }

    async fn read(&self, pr: &str) -> Result<ChangeText, String> {
        let change = self.forge.read_change(pr).await;
        let change = change.map_err(|error| format!("cannot read {pr}: {error}"))?;
        Ok(ChangeText {
            title: change.title,
            description: change.description,
        })
    }

    fn is_replaced(&self, pr: &str) -> bool {
        let last = self.texts.last(self.step, pr);
        last.is_some_and(|it| matches!(it.state, State::Replaced(_)))
    }

    /// Whether the owner keeps what `pr` says, which is `now`.
    fn is_kept(&self, pr: &str, now: &ChangeText) -> bool {
        let last = self.texts.last(self.step, pr);
        last.is_some_and(|it| it.state == State::Left(Why::Kept) && same(&it.before, now))
    }

    /// What `pr` says now, once it is known what came of a write that was cut off. None
    /// where it has to stay, which is kept.
    async fn now(
        &mut self,
        pr: &str,
        recorded: Option<&str>,
    ) -> Result<Option<ChangeText>, String> {
        let now = self.read(pr).await?;
        self.texts.settle(pr, &now);
        self.save()?;
        let mut why = self.texts.differs(pr, &now, recorded);
        if why.is_none() {
            let is_own = self.forge.is_text_of(pr, &self.me).await;
            let is_own = is_own.map_err(|error| format!("cannot read who wrote {pr}: {error}"))?;
            why = (!is_own).then_some(Why::Foreign);
        }
        let Some(why) = why else {
            return Ok(Some(now));
        };
        self.put(pr, &now, State::Left(why))?;
        Ok(None)
    }

    /// Put `after` in the place of what `pr` says, which is `now`.
    async fn replace(
        &mut self,
        pr: &str,
        now: &ChangeText,
        after: &ChangeText,
    ) -> Result<(), String> {
        let after = after.public().map_err(|error| error.to_string())?;
        check(now, &after, self.forge.kind())?;
        let last = self.texts.last(self.step, pr);
        let shown = last.and_then(|it| match &it.state {
            State::Shown | State::Left(Why::Kept) => Some(&it.before),
            State::Replaced(after) => Some(after),
            _ => None,
        });
        if shown.is_none_or(|shown| !same(shown, now)) {
            return Err(format!(
                "this step hasn't read what {pr} says now: run `own-text` without --pr, and begin with the text that it gives"
            ));
        }
        if same(now, &after) {
            // Made again after the write, it has nothing more to do.
            return if self.is_replaced(pr) {
                Ok(())
            } else {
                Err(format!("that is what {pr} says already"))
            };
        }
        self.put(pr, now, State::Writing(after.clone()))?;
        let written = self.forge.write_change_text(pr, now, &after).await;
        // The answer alone proves nothing.
        let now = self.read(pr).await?;
        if written.is_ok() && !same(&now, &after) && self.is_still(pr, &now) {
            return Err(format!(
                "{pr} doesn't show its new text yet: run this again"
            ));
        }
        self.texts.settle(pr, &now);
        self.save()?;
        match written {
            Err(error) if !self.texts.is_settled(self.step, pr) => {
                Err(format!("{pr} says what it said: {error}. Run this again"))
            }
            _ => Ok(()),
        }
    }

    /// A line for each text of the step, with a file in `dir`, written anew if `is_new`,
    /// for what is still to be repaired.
    fn lines(&self, dir: &Path, is_new: bool) -> Result<Vec<String>, String> {
        let lines = self.texts.of(self.step).into_iter().map(|one| {
            let pr = &one.pr;
            Ok(match &one.state {
                State::Left(why) => format!("left {pr}: {}", why.as_str()),
                State::Replaced(_) => format!("replaced {pr}"),
                State::Shown | State::Writing(_) => {
                    let file = shown(dir, pr, &one.before, is_new)?;
                    format!("text {pr} {}", file.display())
                }
            })
        });
        lines.collect()
    }

    /// Whether `now` is what `pr` said before this step's write.
    fn is_still(&self, pr: &str, now: &ChangeText) -> bool {
        let last = self.texts.last(self.step, pr);
        last.is_some_and(|it| same(&it.before, now))
    }
}

/// Refuse to name `one` as left where none of `named` is about a text of it.
fn may_be_left(step: &Step, named: &[Named], one: &str) -> Result<(), String> {
    let mut others = named.iter().flat_map(|it| &it.others);
    if others.any(|it| it == one) {
        return Ok(());
    }
    Err(format!(
        "no settled finding of {} is about what {one} says",
        step.name
    ))
}

/// `own-text`.
///
/// # Errors
/// Refuses a step that is over, a PR or an issue that none of its findings names, and a
/// new text that larch wouldn't post. Names what can't be read or written.
pub fn own_text(args: &OwnTextArgs) -> Verb {
    let run = Run::open(&args.run)?;
    if !protocol::keeps_landings(run.protocol()?) {
        return Err("`own-text` is a command of protocol 3".to_owned());
    }
    let table = run.table()?;
    let step = named_step(&table, &args.step)?;
    if step.state.is_finished() {
        return Err(format!("step {} is over", step.name));
    }
    let named = named(&run, step)?;
    let landed = landed::of_run(&run)?.unwrap_or_default();
    let prs = landed.landings.iter().filter(|landing| {
        let mut all = named.iter().flat_map(|it| &it.prs);
        all.any(|it| *it == landing.pr)
    });
    let prs: Vec<(&str, Option<&str>)> =
        prs.map(|it| (it.pr.as_str(), it.text.as_deref())).collect();
    let is_pr = |one: &str| prs.iter().any(|it| it.0 == one);
    let wanted = match (&args.pr, &args.text) {
        (Some(pr), Some(file)) => {
            if !is_pr(pr) {
                return Err(format!(
                    "no settled finding of {} is about what {pr} says",
                    step.name
                ));
            }
            let text = parse(&read_file(file)?);
            Some((
                pr,
                text.map_err(|why| format!("{}: {why}", file.display()))?,
            ))
        }
        _ => None,
    };
    if let Some(one) = args.left.as_deref().filter(|it| !is_pr(it)) {
        may_be_left(step, &named, one)?;
    }
    let (place, dir) = (place(&run)?, run.step_dir(&step.name)?);
    let _lock = RecordLock::take(place.join("own-texts.lock"), "own-text", &step.name)?;
    let texts = texts(&run)?;
    if prs.is_empty() && args.left.is_none() && texts.of(&step.name).is_empty() {
        return Ok(Outcome::ok(vec![
            "none: no settled finding of this step is about what a landed pull request says"
                .to_owned(),
            ISSUES.to_owned(),
        ]));
    }
    let mut lines = with_forge(&run.epic(), async |forge, _| {
        let me = forge.current_user().await;
        let mut repair = Repair {
            forge,
            me: me.map_err(|error| error.to_string())?,
            step: &step.name,
            place: &place,
            texts: texts.clone(),
        };
        if let Some(issue) = args.left.as_ref().filter(|it| !is_pr(it)) {
            // Its text isn't read: nothing would be done with it.
            let untold = ChangeText {
                title: String::new(),
                description: String::new(),
            };
            repair.put(issue, &untold, State::Left(Why::Issue))?;
        }
        for (pr, recorded) in &prs {
            let now = repair.now(pr, *recorded).await?;
            match (&wanted, now) {
                (Some((one, after)), Some(now)) if one == pr => {
                    repair.replace(pr, &now, after).await?;
                }
                (None, Some(now)) if args.left.as_deref() == Some(*pr) => {
                    repair.put(pr, &now, State::Left(Why::Kept))?;
                }
                (None, Some(now)) if !repair.is_replaced(pr) && !repair.is_kept(pr, &now) => {
                    repair.put(pr, &now, State::Shown)?;
                }
                _ => {}
            }
        }
        let mut lines = repair.lines(&dir, wanted.is_none())?;
        if let Some(done) = repair
            .texts
            .done(&step.name, &named, has_private(&run, &step.name)?)
        {
            lines.push(format!("done_by: {done}"));
        } else {
            lines.extend([TEXTS, ISSUES].map(str::to_owned));
        }
        Ok(lines)
    })?;
    if lines.iter().any(|it| it.starts_with("replaced ")) {
        lines.push(
            "history: the forge may still show its readers the text before. Say so in your account"
                .to_owned(),
        );
    }
    Ok(Outcome::ok(lines))
}

/// The file in `dir` with what `pr` says, written anew if `is_new`.
fn shown(dir: &Path, pr: &str, text: &ChangeText, is_new: bool) -> Result<PathBuf, String> {
    let name = format!("{}.md", file_name(pr));
    let dir = dir.join(SHOWN);
    if is_new {
        fs::create_dir_all(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
        let text = whole(text).replace("\r\n", "\n");
        write_durable(&dir, &name, text.as_bytes(), None)?;
    }
    Ok(dir.join(name))
}
