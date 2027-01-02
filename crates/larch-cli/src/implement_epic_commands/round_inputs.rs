//! Binding a round to its inputs before a reviewer call (#9764): the record
//! `inputs-<n>.md`, the reviewer's part and each ended call, posted on the
//! step's first PR. The rules are [`larch_core::implement_epic::inputs`]'s.

use super::{
    Run, all_file_names,
    cleaning::clones_dir,
    file_names,
    merge_target::reserved_prs,
    posting,
    publishing::{Destination, establish, reserved},
    read_optional_file,
    recovering::earlier_dirs,
    review_first::child_inputs,
    round_files::{self, check_pr},
    write_atomic,
};
use larch_core::implement_epic::{
    checks::Files,
    forge::{ChangeRequest, ChangeState, FailureKind, RunForge},
    inputs::{self, Inputs},
    landing::holds,
    read_evidence,
    reviewed::{list_round, reviewer_file},
    rounds,
    staging::is_full_id,
    step_panel,
    table::{Step, project_of},
};
use std::{collections::BTreeMap, fs, path::Path};

/// Git's reflog words for a commit made in the clone itself, never a fetch,
/// a checkout or a clone.
const MADE_HERE: [&str; 6] = ["commit", "cherry-pick", "rebase", "merge", "revert", "am"];

/// The round whose findings the check in round `round` checks: `findings` is
/// that round's trusted `findings-<n>.md` in the step's `dir`, and the one an
/// `after-<m>.md` names.
///
/// # Errors
/// Refuses any other file: which heads its findings were read at is unknown.
pub(super) fn source_of(
    dir: &Path,
    files: &Files,
    round: u32,
    findings: &Path,
) -> Result<u32, String> {
    let own = || {
        let name = findings.file_name()?.to_str()?;
        let there = fs::canonicalize(dir).ok()?.join(name);
        let source = list_round(name).filter(|source| *source < round)?;
        (files.contains_key(name) && fs::canonicalize(findings).ok()? == there).then_some(source)
    };
    let after = files
        .get(&format!("after-{round}.md"))
        .and_then(|text| rounds::after_of(text));
    own()
        .filter(|source| after.is_none_or(|after| after == *source))
        .ok_or_else(|| {
            format!(
                "--findings {} is not the step's own findings-<n>.md of the round checked: the heads it was read at are unknown",
                findings.display()
            )
        })
}

/// The step's files that count, for a reviewer call and for a post: what shows
/// a destination or is posted is read as the gate reads it.
///
/// # Errors
/// A list of carried copies that cannot be read, and a file that counts but is
/// no regular file, any link among them.
pub(super) fn trusted(dir: &Path) -> Result<Files, String> {
    round_files::evidence_files(dir)
}

/// A check's starting heads: those of the round its findings came from.
///
/// # Errors
/// Refuses a check no file gives a start, a `given` head other than the one
/// read, a `-` for an open PR, and an open PR where a merged one was read.
pub(super) fn start(
    files: &Files,
    (round, source): (u32, u32),
    changes: &[ChangeRequest],
    given: Option<Vec<Option<String>>>,
) -> Result<Vec<Option<String>>, String> {
    let read = inputs::starting(files, round, source, &references(changes))?.ok_or_else(|| {
        format!(
            "no file of round {source} tells the heads it read: the change needs a fresh review"
        )
    })?;
    let given = given.map_or_else(
        || vec![None; changes.len()],
        |given| given.into_iter().map(Some).collect(),
    );
    read.into_iter()
        .zip(given)
        .zip(changes)
        .map(|((read, given), change)| {
            let pr = &change.reference;
            let open = change.state != ChangeState::Merged;
            match given {
                Some(Some(given)) if !given.eq_ignore_ascii_case(&read) => Err(format!(
                    "--before gives {given} for {pr}, last read at {read}: what was pushed between would go unread"
                )),
                Some(None) if open => Err(format!("--before gives `-` for {pr}, which is open")),
                _ if open && read == "-" => {
                    Err(format!("{pr} was read as merged, and the forge has it open"))
                }
                _ => Ok((read != "-").then_some(read)),
            }
        })
        .collect()
}

fn references(changes: &[ChangeRequest]) -> Vec<String> {
    changes
        .iter()
        .map(|change| change.reference.clone())
        .collect()
}

/// Whether a clone of the step made the PR's head: a local branch of the PR's
/// source branch, in a clone of its source project, whose reflog has the
/// forge's head as a commit made there. A clone only given the PR fetched it.
async fn made_here(
    forge: &dyn RunForge,
    dir: &Path,
    change: &ChangeRequest,
) -> Result<bool, String> {
    let Some(source) = &change.source_project else {
        return Ok(false);
    };
    let url = forge
        .settings(source)
        .await
        .map_err(|error| format!("cannot read {source}'s settings: {error}"))?
        .clone_url;
    let clones = clones_dir(dir)?;
    Ok(file_names(&clones).into_iter().any(|name| {
        // What a link leads to is no clone of the step's.
        let clone = clones.join(name);
        if !fs::symlink_metadata(&clone).is_ok_and(|meta| meta.file_type().is_dir()) {
            return false;
        }
        let git = clone.join(".git");
        let origin = fs::read_to_string(git.join("config")).unwrap_or_default();
        let log = git.join("logs/refs/heads").join(&change.branch);
        let log = fs::read_to_string(log).unwrap_or_default();
        origin
            .lines()
            .any(|line| line.trim() == format!("url = {url}"))
            && log.lines().any(|line| {
                let Some((ids, what)) = line.split_once('\t') else {
                    return false;
                };
                ids.split(' ').nth(1) == Some(change.head.as_str())
                    && MADE_HERE.iter().any(|word| what.starts_with(word))
            })
    }))
}

/// The PRs the state table and the step's own records say are the step's.
pub(super) fn known(run: &Run, step: &str, files: &Files) -> Result<Vec<String>, String> {
    let table = run.table()?;
    let row = table.get(step).ok_or_else(|| format!("no step `{step}`"))?;
    let recorded = inputs::records(step, files).flat_map(|record| record.references());
    Ok(row.mr.iter().cloned().chain(recorded).collect())
}

/// The PRs of the newest round record of `step` in its directory, and those that its
/// review was given (#9552), none with no record. One carried from an earlier session counts before it is verified:
/// this tells an owner where to look, and shows no PR to be the step's.
///
/// # Errors
/// A directory or a record that can't be read.
pub(super) fn last_read(dir: &Path, step: &str) -> Result<Vec<String>, String> {
    let names = all_file_names(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    let mut files = Files::new();
    if let Some(names) = round_files::renamed_file(dir)
        && let Some(text) = read_evidence(&names)?
    {
        files.insert(inputs::RENAMED_FILE.to_owned(), text);
    }
    for name in names.into_iter().filter(|name| inputs::is_record(name)) {
        if let Some(text) = read_evidence(&dir.join(&name))? {
            files.insert(name, text);
        }
    }
    let mut prs = inputs::records(step, &files)
        .max_by_key(|record| record.round)
        .map_or_default(|record| record.references());
    for pr in reviewed(dir)? {
        if !prs.contains(&pr) {
            prs.push(pr);
        }
    }
    Ok(prs)
}

/// The PRs that the rounds of the review in `dir` were given.
///
/// # Errors
/// Inputs that can't be read.
pub(super) fn reviewed(dir: &Path) -> Result<Vec<String>, String> {
    let rounds = child_inputs::rounds(dir)?;
    Ok(rounds.iter().flat_map(|(_, fixed)| fixed.prs()).collect())
}

/// Those of `prs`, which a record names beside the [`complete`] set, that are `step`'s: none
/// that another step's row has, and, where `must_show`, none that nothing shows to be its own.
///
/// # Errors
/// A PR two steps claim, and a file or a forge read that fails.
pub(super) async fn beside(
    forge: &dyn RunForge,
    run: &Run,
    (step, dir, files): (&str, &Path, &Files),
    (prs, must_show): (Vec<String>, bool),
) -> Result<Vec<String>, String> {
    let has_in_row = |step: &str, pr: &String| -> Result<bool, String> {
        Ok((run.table()?.get(step)).is_some_and(|row| row.mr.contains(pr)))
    };
    let mut own = Vec::new();
    for pr in prs {
        match owner(run, step, &pr)? {
            Owner::Own => {}
            Owner::Other(other) if has_in_row(&other, &pr)? => continue,
            // What names `pr` here is a claim of `step`'s against that of a record.
            Owner::Other(other) | Owner::Both(other) => {
                return Err(claimed_by_both(step, &pr, &other));
            }
        }
        if must_show {
            let change = forge.read_change(&pr).await;
            let change = change.map_err(|error| format!("cannot read {pr}: {error}"))?;
            if !shown(forge, run, step, dir, files, &change).await? {
                continue;
            }
        }
        own.push(pr);
    }
    Ok(own)
}

/// Refuse a PR nothing but the call says is the step's: neither the table, an
/// earlier round's record, a commit made in a clone of the step nor a branch
/// named for the step's issue, which the PR's description then confirms. A
/// description alone shows nothing: any PR can say it.
pub(super) async fn associated(
    forge: &dyn RunForge,
    run: &Run,
    step: &str,
    dir: &Path,
    files: &Files,
    changes: &[ChangeRequest],
) -> Result<(), String> {
    for change in changes {
        if !shown(forge, run, step, dir, files, change).await? {
            return Err(unshown(step, &change.reference));
        }
    }
    Ok(())
}

fn unshown(step: &str, pr: &str) -> String {
    format!(
        "{pr} is not shown to be step {step}'s: neither the state table, an earlier round nor a commit made in a clone of the step has it, and its branch is not `<the issue's number>-<name>` with `part of <the step's issue>` in its description"
    )
}

/// Whose `pr` is, by the table and the rounds' records.
enum Owner {
    /// No other step names it, or `step`'s row does and theirs do not.
    Own,
    /// Another step's row names it, and `step`'s does not.
    Other(String),
    /// Both rows name it, or the records of both and neither row.
    Both(String),
}

/// Whether a step other than `step` has a claim on `pr`: a row outweighs the
/// records of a round, which hold what their call was given.
///
/// # Errors
/// A file that can't be read, and a record of another step that names `pr` and
/// that no fetch verified since the continuation: whose the PR is stays open.
fn owner(run: &Run, step: &str, pr: &String) -> Result<Owner, String> {
    let table = run.table()?;
    let own = table.get(step).is_some_and(|row| row.mr.contains(pr));
    let own_record = || -> Result<bool, String> { records_name(run, step, pr) };
    let mut recorded = None;
    for row in table.steps.iter().filter(|row| row.name != step) {
        if row.mr.contains(pr) {
            let name = row.name.clone();
            return Ok(if own {
                Owner::Both(name)
            } else {
                Owner::Other(name)
            });
        }
        if !own && recorded.is_none() {
            if records_name(run, &row.name, pr)? {
                recorded = Some(row.name.clone());
            } else {
                refuse_carried(run, &row.name, pr)?;
            }
        }
    }
    Ok(match recorded {
        None => Owner::Own,
        Some(name) if own_record()? => Owner::Both(name),
        Some(name) => Owner::Other(name),
    })
}

/// Whether a record of `step`'s rounds names `pr`.
fn records_name(run: &Run, step: &str, pr: &String) -> Result<bool, String> {
    let dir = run.dir.join("steps").join(step);
    let files = trusted(&dir)?;
    if inputs::records(step, &files).any(|record| record.references().contains(pr)) {
        return Ok(true);
    }
    // A run before this one may have begun the review, and no call took it over yet.
    for dir in std::iter::once(dir).chain(earlier_dirs(run, step)?) {
        let rounds = child_inputs::rounds(&dir)?;
        if rounds.iter().any(|(_, fixed)| fixed.prs().contains(pr)) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Refuse `pr` while a record carried into `step`'s directory names it: until
/// a fetch verifies it, it neither shows the PR to be the step's nor rules
/// that out.
fn refuse_carried(run: &Run, step: &str, pr: &str) -> Result<(), String> {
    let dir = run.dir.join("steps").join(step);
    let files = trusted(&dir)?;
    let names = |text: &str| {
        inputs::mentions(text, pr)
            || inputs::read_record(&files, text)
                .is_some_and(|record| record.references().iter().any(|own| own == pr))
    };
    for name in carried_records(&dir)? {
        if read_evidence(&dir.join(&name))?.is_some_and(|text| names(&text)) {
            return Err(format!(
                "whose {pr} is can't be told: {name} of step {step}, carried from an earlier session, names it and is not verified: run `round-fetch --step {step}` with its PRs"
            ));
        }
    }
    Ok(())
}

fn owned_by(step: &str, pr: &str, other: &str) -> String {
    format!("{pr} is not shown to be step {step}'s: it is step {other}'s")
}

pub(super) fn claimed_by_both(step: &str, pr: &str, other: &str) -> String {
    format!("{pr} is not shown to be step {step}'s alone: step {other}'s records name it too")
}

/// Why `pr` is another step's than `step`'s, by the rows and the records.
///
/// # Errors
/// As [`owner`].
pub(super) fn taken(run: &Run, step: &str, pr: &String) -> Result<Option<String>, String> {
    Ok(match owner(run, step, pr)? {
        Owner::Own => None,
        Owner::Other(other) => Some(owned_by(step, pr, &other)),
        Owner::Both(other) => Some(claimed_by_both(step, pr, &other)),
    })
}

/// Why `change` may not complete `step` or free its clones (#9788). A PR
/// another step's row or records name is that step's, whatever its branch and
/// description say: the parts of a split share an issue. So is one that a
/// round of `step` was given by mistake.
///
/// # Errors
/// A read that fails: it shows nothing either way.
pub(super) async fn foreign(
    forge: &dyn RunForge,
    run: &Run,
    step: &str,
    dir: &Path,
    files: &Files,
    change: &ChangeRequest,
) -> Result<Option<String>, String> {
    let pr = &change.reference;
    if let Some(why) = taken(run, step, pr)? {
        return Ok(Some(why));
    }
    let own = shown(forge, run, step, dir, files, change).await?;
    Ok((!own).then(|| unshown(step, pr)))
}

/// Why no review of `step` may be posted on `change`: another step has a claim on it, or
/// nothing but the call says that it is `step`'s. One that its review was given already
/// was asked about then.
///
/// # Errors
/// As [`foreign`].
pub(super) async fn unproven(
    forge: &dyn RunForge,
    run: &Run,
    step: &str,
    change: &ChangeRequest,
) -> Result<Option<String>, String> {
    let pr = &change.reference;
    if records_name(run, step, pr)? {
        return taken(run, step, pr);
    }
    let dir = run.step_dir(step)?;
    foreign(forge, run, step, &dir, &trusted(&dir)?, change).await
}

/// The rounds' records the continuation carried into `dir` and no fetch
/// verified. An addition to one, such as an ended call, names no PR.
///
/// # Errors
/// As [`round_files::read_carried`].
fn carried_records(dir: &Path) -> Result<Vec<String>, String> {
    let mut names = round_files::read_carried(dir)?.names;
    names.retain(|name| inputs::is_record(name));
    Ok(names)
}

/// Whether `dir` has one of [`carried_records`], or may, the list being
/// unreadable.
fn unverified(dir: &Path) -> bool {
    carried_records(dir).map_or(true, |names| !names.is_empty())
}

/// [`trusted`], once each record carried from an earlier session is verified:
/// until then it names no PR, and [`complete`] would leave its PRs out. They
/// are fetched from the step's PRs and `prs`.
///
/// # Errors
/// A fetch that fails, and a record it leaves unverified.
pub(super) async fn verified(
    forge: &dyn RunForge,
    run: &Run,
    step: &str,
    dir: &Path,
    prs: &[String],
) -> Result<Files, String> {
    if unverified(dir) {
        round_files::fetch_step(forge, run, step, prs).await?;
        if unverified(dir) {
            return Err(format!(
                "the round records of {step} carried from an earlier session are not verified: run `round-fetch` with the step's PRs"
            ));
        }
    }
    trusted(dir)
}

/// The step's complete set of PRs (#9788), each once: those the table and the
/// rounds' records name, but for one that is another step's by its row, then
/// those its reservations name that are not [`foreign`], since a reservation
/// holds only what its call was given.
///
/// # Errors
/// A PR two steps claim, and a file or a forge read that fails, one for a PR
/// that is there among them. A PR not found is one that is not there only when
/// another of its project can be read: a forge gives a project it denies the
/// same answer.
pub(super) async fn complete(
    forge: &dyn RunForge,
    run: &Run,
    step: &str,
    dir: &Path,
    files: &Files,
) -> Result<Vec<String>, String> {
    let mut prs: Vec<String> = Vec::new();
    for pr in known(run, step, files)? {
        if prs.contains(&pr) {
            continue;
        }
        match owner(run, step, &pr)? {
            Owner::Own => prs.push(pr),
            Owner::Other(_) => {}
            Owner::Both(other) => return Err(claimed_by_both(step, &pr, &other)),
        }
    }
    let (mut missing, mut read) = (Vec::new(), Vec::new());
    for pr in reserved(dir)?.into_iter().flatten() {
        if prs.contains(&pr) || check_pr(run, &pr).is_err() {
            continue;
        }
        let change = match forge.read_change(&pr).await {
            Ok(change) => change,
            Err(error) if error.kind == FailureKind::NotFound => {
                missing.push((pr, error));
                continue;
            }
            Err(error) => return Err(format!("cannot read {pr}: {error}")),
        };
        read.push(pr.clone());
        if foreign(forge, run, step, dir, files, &change)
            .await?
            .is_none()
        {
            prs.push(pr);
        }
    }
    for (pr, error) in missing {
        let project = project_of(&pr);
        let same = |other: &&String| project_of(other) == project;
        let readable = read.iter().any(|other| same(&other))
            || match prs.iter().find(same) {
                Some(other) => forge.read_change(other).await.is_ok(),
                None => false,
            };
        if !readable {
            return Err(format!("cannot read {pr}: {error}"));
        }
    }
    Ok(prs)
}

/// Refuse a PR of `given` that the state does not list as `step`'s and that is
/// not of its [`complete`] set: one opened since the last hand-back is, once a
/// round reserved it (#10081).
///
/// # Errors
/// That refusal, and a file or a forge read that fails.
pub(super) async fn hold_own(
    forge: &dyn RunForge,
    run: &Run,
    step: &Step,
    given: &[String],
) -> Result<(), String> {
    if given.iter().all(|pr| step.mr.contains(pr)) {
        return Ok(());
    }
    let name = &step.name;
    let dir = run.step_dir(name)?;
    let files = trusted(&dir)?;
    let own = complete(forge, run, name, &dir, &files).await?;
    let other = |pr: &&String| !step.mr.contains(*pr) && !own.contains(*pr);
    let Some(pr) = given.iter().find(other) else {
        return Ok(());
    };
    let change = forge.read_change(pr).await;
    let change = change.map_err(|error| format!("cannot read {pr}: {error}"))?;
    let why = foreign(forge, run, name, &dir, &files, &change).await?;
    Err(why.unwrap_or_else(|| {
        format!("no round of step {name} names {pr}: reserve one with `round --prs` first")
    }))
}

/// The PRs of `step`, in order: `given` when it holds each that the state
/// lists, else the state's. [`hold_own`] judges those the state does not list.
pub(super) fn listed(step: &Step, given: &[String]) -> Vec<String> {
    if holds(given, &step.mr) {
        given.to_vec()
    } else {
        step.mr.clone()
    }
}

/// The PRs of round `round`, in order: those its record names, else those of
/// its reservation; none with neither.
///
/// # Errors
/// A record that is not the round's.
pub(super) fn round_prs(dir: &Path, files: &Files, round: u32) -> Result<Vec<String>, String> {
    Ok(inputs::of_round(files, round)?
        .map_or_else(|| reserved_prs(dir, round), |record| record.references()))
}

/// The whole list of `step`'s PRs, in order, for a call given `prs`, the list
/// or only some of it: that of `round` or the state, by [`listed`], and after
/// it each other of `prs`; or `prs`, when it holds all of that.
pub(super) fn whole(step: &Step, round: &[String], prs: &[String]) -> Vec<String> {
    let mut list = listed(step, round);
    if holds(prs, &list) {
        return prs.to_vec();
    }
    for pr in prs {
        if !list.contains(pr) {
            list.push(pr.clone());
        }
    }
    list
}

/// Whether something but the call shows `change` to be `step`'s, by the rule of
/// [`associated`].
///
/// # Errors
/// A read that fails: it shows nothing either way.
pub(super) async fn shown(
    forge: &dyn RunForge,
    run: &Run,
    step: &str,
    dir: &Path,
    files: &Files,
    change: &ChangeRequest,
) -> Result<bool, String> {
    let table = run.table()?;
    let row = table.get(step).ok_or_else(|| format!("no step `{step}`"))?;
    let named = row.issue.as_deref().is_some_and(|issue| {
        change.source_project.as_deref() == project_of(&change.reference)
            && inputs::branch_of(&change.branch, issue)
            && inputs::of_issue(&change.reference, &change.description, issue)
    });
    let known = known(run, step, files)?.contains(&change.reference);
    Ok(known || named || made_here(forge, dir, change).await?)
}

/// Add to `read`, the files a fetch chose, the run's proved names of moved
/// repositories, and prove those its records need (#10130): the forge answers
/// for an old name with the repository's number, and the present name is that
/// number's. An equal PR number, head, branch or author proves nothing. The
/// projects of the step's known PRs, given beside `step`, are not asked.
///
/// # Errors
/// A repository that moved to a place that can't be read, and a file error.
async fn prove_names(
    forge: &dyn RunForge,
    dir: &Path,
    (step, mut asked): (&str, Vec<String>),
    trusted: &Files,
    read: &mut Files,
) -> Result<(), String> {
    let mut names = trusted
        .get(inputs::RENAMED_FILE)
        .cloned()
        .unwrap_or_default();
    read.insert(inputs::RENAMED_FILE.to_owned(), names.clone());
    let records: Vec<Inputs> = inputs::records(step, read).collect();
    for pr in records.iter().flat_map(|record| &record.prs) {
        let project = project_of(&pr.reference).unwrap_or_default();
        // A fork is a repository of its own. Any PR's route tells its move.
        let fork = (pr.source_project != project)
            .then(|| pr.reference.replacen(project, &pr.source_project, 1));
        for reference in [Some(pr.reference.clone()), fork].into_iter().flatten() {
            let project = project_of(&reference).unwrap_or_default().to_owned();
            if project.is_empty() || asked.contains(&project) {
                continue;
            }
            asked.push(project.clone());
            // Any other answer is judged where the PR itself is read.
            let Err(error) = forge.read_change(&reference).await else {
                continue;
            };
            let Some(place) = error.moved.as_deref() else {
                continue;
            };
            let (Some(id), Some(to)) = (place.id, &place.to) else {
                return Err(format!("cannot read {reference}: {error}"));
            };
            names = inputs::with_renamed(&names, &project, to, id);
            if let Some(file) = round_files::renamed_file(dir) {
                write_atomic(&file, &names)?;
            }
        }
    }
    read.insert(inputs::RENAMED_FILE.to_owned(), names);
    Ok(())
}

/// Take from `selection` each round's record that names a PR nothing shows to
/// be the step's, with the additions to it: a `skipped` line for each. A record
/// read from a PR shows its PRs to be the step's from then on, so it is held to
/// the table, the trusted records and the forge first (#9786).
///
/// # Errors
/// A forge read that fails, but for a PR that is not there.
pub(super) async fn drop_foreign(
    forge: &dyn RunForge,
    run: &Run,
    step: &str,
    selection: &mut rounds::Selection,
) -> Result<(), String> {
    let dir = run.step_dir(step)?;
    let files = trusted(&dir).unwrap_or_default();
    let mut of_step: BTreeMap<String, bool> = known(run, step, &files)?
        .into_iter()
        .map(|pr| (pr, true))
        .collect();
    let mut read = selection.files.clone();
    let projects = of_step.keys().filter_map(|pr| project_of(pr));
    let projects = projects.map(str::to_owned).collect();
    prove_names(forge, &dir, (step, projects), &files, &mut read).await?;
    for record in inputs::records(step, &read) {
        for pr in record.references() {
            if !of_step.contains_key(&pr) {
                let is = check_pr(run, &pr).is_ok()
                    && match forge.read_change(&pr).await {
                        Ok(change) => shown(forge, run, step, &dir, &files, &change).await?,
                        Err(error) if error.kind == FailureKind::NotFound => false,
                        Err(error) => return Err(format!("cannot read {pr}: {error}")),
                    };
                of_step.insert(pr.clone(), is);
            }
            if of_step[&pr] {
                continue;
            }
            let name = Inputs::file(record.round);
            let addition = format!("inputs-{}-", record.round);
            selection.files.remove(&name);
            selection
                .files
                .retain(|file, _| !file.starts_with(&addition));
            let id = selection.chosen.get(&name).map_or("", String::as_str);
            selection.skipped.push(format!(
                "skipped {name} comment {id}: it names {pr}, which is not shown to be step {step}'s"
            ));
            break;
        }
    }
    Ok(())
}

/// Whether a round that read `prs` has a record: one of an earlier larch has
/// none, and its targets are unknown.
pub(super) fn recorded(files: &Files, prs: &[String]) -> bool {
    let rounds = files.keys().filter_map(|name| rounds::round_of_any(name));
    matches!(
        inputs::newest(files, rounds.max().unwrap_or(0), prs),
        Ok(Some(_))
    )
}

/// Settle `file` as `text`, or as what is there first, on `pr`, the step's
/// first PR. A local file counts only as one of the trusted `files`: a carried
/// copy is never posted, and gives way to what counts, which is returned once
/// it `fits` the call, before it is written.
async fn settle(
    forge: &dyn RunForge,
    to: &Destination,
    files: &Files,
    (file, text): (&str, &str),
    fits: impl Fn(&str) -> Result<(), String>,
) -> Result<String, String> {
    let local = files.get(file).map(String::as_str);
    let post = Ok(local.unwrap_or(text));
    let (posted, counts) = round_files::post_text(forge, to, file, post).await;
    let counts = counts?
        .ok_or_else(|| format!("{posted}: {file} is not on {}, so no call starts", to.pr))?;
    fits(&counts)?;
    if local != Some(counts.as_str()) {
        round_files::write_verified(&to.dir, file, &counts)?;
    }
    Ok(counts)
}

/// Post an addition to a round's record and read it back: why it is not the
/// PR's, as a line.
pub(super) async fn post_addition(
    forge: &dyn RunForge,
    to: &Destination,
    (file, text): (&str, &str),
) -> Option<String> {
    let (posted, counts) = round_files::post_text(forge, to, file, Ok(text)).await;
    match counts {
        Ok(Some(there)) if there == text => None,
        Ok(Some(_)) => Some(format!("unposted {file} {} holds another", to.pr)),
        _ if !posted.starts_with("posted ") => Some(posted),
        Err(why) => Some(format!("unposted {file} it was not read back: {why}")),
        Ok(None) => Some(format!("unposted {file} it was not read back")),
    }
}

/// Hold a call for `prs` to what is here before anything is posted on the
/// first of them: the round's record, else, for a call that is to `post`, that
/// this PR is the step's.
///
/// # Errors
/// Other PRs than the record's, or another order; a record of another form or
/// step; and a PR not shown to be the step's.
pub(super) async fn held(
    forge: &dyn RunForge,
    run: &Run,
    (step, round): (&str, u32),
    prs: &[String],
    post: bool,
) -> Result<(), String> {
    let dir = run.step_dir(step)?;
    let files = trusted(&dir)?;
    if let Some(record) = inputs::of_round(&files, round)? {
        if record.step != step {
            let name = Inputs::file(round);
            return Err(format!("{name} is step {}'s", record.step));
        }
        return record.asked_of(prs);
    }
    let Some(first) = prs.first().filter(|_| post) else {
        return Ok(());
    };
    if known(run, step, &files)?.contains(first) {
        return Ok(());
    }
    let change = forge.read_change(first).await;
    let change = change.map_err(|error| format!("cannot read {first}: {error}"))?;
    associated(forge, run, step, &dir, &files, &[change]).await
}

/// Settle each post of round `round`'s record and additions that is not
/// confirmed and whose outcome is unknown, or whose comment is there after all
/// (#9525): the files, and the lines of what is still not on the PR.
async fn settle_posts(
    forge: &dyn RunForge,
    to: &Destination,
    round: u32,
) -> Result<(Vec<String>, Vec<String>), String> {
    let mut open = posting::open_posts(&to.dir)?;
    open.retain(|name| name.starts_with("inputs-") && rounds::round_of_any(name) == Some(round));
    let mut lines = Vec::new();
    if open.is_empty() {
        return Ok((open, lines));
    }
    let there = round_files::counting_files(forge, &to.step, &to.pr).await?;
    let mut settled = Vec::new();
    for file in open {
        if !posting::is_unknown(&to.dir, &file)? && !there.contains_key(&file) {
            continue;
        }
        let text = to.read(&file);
        let (posted, _) = round_files::post_text(forge, to, &file, text.as_deref()).await;
        if !posted.starts_with("posted ") {
            lines.push(posted);
        }
        settled.push(file);
    }
    Ok((settled, lines))
}

/// Post what the first PR of round `round`'s record lacks of it and its
/// additions here, as after a post that failed; nothing for a record that is
/// not the PR's. A post not confirmed is settled first. The lines of what is
/// still not on it.
pub(super) async fn post_missing(
    forge: &dyn RunForge,
    to: &Destination,
    round: u32,
) -> Vec<String> {
    let (step, dir) = (to.step.as_str(), to.dir.as_path());
    let record = Inputs::file(round);
    let (settled, mut lines) = match settle_posts(forge, to, round).await {
        Ok(ended) => ended,
        Err(why) => return vec![format!("unposted {record} {why}")],
    };
    let missing = async {
        let mut files = trusted(dir)?;
        let all = files.clone();
        files.retain(|name, text| {
            name.starts_with("inputs-")
                && rounds::round_of_any(name) == Some(round)
                && inputs::fault(step, name, text, &all).is_none()
        });
        let Some(text) = files.remove(&record) else {
            return Ok(Vec::new());
        };
        let account = round_files::run_account(forge).await?;
        let comments = round_files::comments_of(forge, std::slice::from_ref(&to.pr)).await?;
        let there = rounds::select(step, &comments, &account).files;
        if there.get(&record).is_some_and(|posted| *posted != text) {
            return Ok(Vec::new());
        }
        files.retain(|name, _| !there.contains_key(name));
        let mut missing = Vec::new();
        if !there.contains_key(&record) {
            missing.push((record.clone(), text));
        }
        missing.extend(files);
        Ok::<_, String>(missing)
    };
    let missing = match missing.await {
        Ok(missing) => missing,
        Err(why) => {
            lines.push(format!("unposted {record} {why}"));
            return lines;
        }
    };
    for (file, text) in missing.iter().filter(|(file, _)| !settled.contains(file)) {
        lines.extend(post_addition(forge, to, (file, text)).await);
    }
    lines
}

/// A call as its round is bound to it.
pub(super) struct Call<'a> {
    pub inputs: Inputs,
    /// The reviewer whose part it fills, and a check's finding numbers;
    /// `None` for a vote.
    pub part: Option<(&'a str, Vec<u32>)>,
    /// The step's first PR, which holds the round's record.
    pub pr: &'a str,
}

/// Bind the round to `call`'s inputs, or to those it has already, and
/// record the reviewer's part: the record's text, `None` for a round an
/// earlier larch began, whose answers must agree with the call.
///
/// # Errors
/// Refuses, before a CLI starts, a PR not shown to be the step's, one
/// retargeted since the change was read, inputs that differ from the round's,
/// and a record that cannot be posted and read back.
pub(super) async fn bind(
    forge: &dyn RunForge,
    run: &Run,
    call: &Call<'_>,
    changes: &[ChangeRequest],
) -> Result<Option<String>, String> {
    let own = &call.inputs;
    let dir = run.step_dir(&own.step)?;
    let files = trusted(&dir)?;
    let name = Inputs::file(own.round);
    let prs = own.references();
    if !files.contains_key(&name)
        && let Some(heads) = inputs::read_in(&files, own.round, &prs)?
    {
        if heads != own.heads() {
            return Err(format!(
                "round {} read {}, not {}: a moved head takes a round of its own",
                own.round,
                heads.join(","),
                own.heads().join(",")
            ));
        }
        return Ok(None);
    }
    associated(forge, run, &own.step, &dir, &files, changes).await?;
    // A vote is of its own round, whose review may have read a new target.
    let before = if own.role == inputs::PANEL {
        own.round
    } else {
        own.round.saturating_sub(1)
    };
    if own.role != "review"
        && let Some(read) = inputs::newest(&files, before, &prs)?
    {
        let now = changes
            .iter()
            .map(|change| (change.reference.clone(), change.clone()))
            .collect();
        if let Some(pr) = inputs::retargeted(forge, &read, &now)
            .await
            .map_err(|error| error.to_string())?
        {
            return Err(format!(
                "{pr} retargeted since round {}: its change needs a new review",
                read.round
            ));
        }
    }
    let to = establish(forge, run, &own.step, call.pr, Some(own.round)).await?;
    let bound = |text: &str| {
        let bound = inputs::read_record(&files, text)
            .filter(|bound| (&bound.step, bound.round) == (&own.step, own.round))
            .ok_or_else(|| format!("{name} is no record of round {}", own.round))?;
        bound.differs(own).map_or(Ok(bound), |why| {
            Err(format!("round {} was asked of {why}", own.round))
        })
    };
    let fits = |text: &str| bound(text).map(drop);
    let text = settle(forge, &to, &files, (&name, &own.text()), fits).await?;
    let bound = bound(&text)?;
    let unposted = post_missing(forge, &to, own.round).await;
    if !unposted.is_empty() {
        return Err(unposted.join("; "));
    }
    if let Some((reviewer, findings)) = &call.part {
        bound.planned(reviewer, findings)?;
        let (file, part) = inputs::assignment(&text, own.round, reviewer, findings);
        let fits = |counts: &str| {
            if counts == part {
                return Ok(());
            }
            Err(format!(
                "{file} gives {reviewer} another part of round {}",
                own.round
            ))
        };
        settle(forge, &to, &files, (&file, &part), fits).await?;
    }
    Ok(Some(text))
}

/// The reviewers the step was given: those `panel` last recorded for it;
/// none when it never ran.
///
/// # Errors
/// A log that is there and can't be read.
pub(super) fn panel(dir: &Path) -> Result<Vec<String>, String> {
    let log = read_optional_file(&dir.join("log.md"))?;
    let panel = step_panel::last_panel(&log).unwrap_or_default();
    Ok(panel.iter().map(|cli| cli.as_str().to_owned()).collect())
}

/// The reviewers that review round `round` owes: those its record names, else,
/// for a new round, those `panel` recorded and any more that the step's first
/// review was given.
///
/// # Errors
/// A new round of a step whose log gives no panel or can't be read.
pub(super) fn review_panel(dir: &Path, step: &str, round: u32) -> Result<Vec<String>, String> {
    let files = trusted(dir)?;
    if let Some(bound) = inputs::of_round(&files, round)? {
        return Ok(bound.panel);
    }
    // An earlier larch began it: its answers are there with no record.
    if files
        .keys()
        .any(|name| reviewer_file(name).is_some_and(|(of, _)| of == round))
    {
        return panel(dir);
    }
    let no_panel = |why: &str| {
        format!(
            "{why}, so round {round} has no reviewers: run `panel --step {step}` with an `--add` for each reviewer the operator added, then this again"
        )
    };
    let mut given = panel(dir).map_err(|why| no_panel(&why))?;
    if given.is_empty() {
        return Err(no_panel("the step's log records no panel"));
    }
    for name in inputs::first_panel(step, &files, round).unwrap_or_default() {
        if !given.contains(&name) {
            given.push(name);
        }
    }
    Ok(given)
}

/// The tip of each PR's target branch, `None` for a merged PR whose target is
/// gone.
///
/// # Errors
/// A forge read that fails, an open PR whose target the forge shows no full
/// commit id of, and a merged PR it names no merge commit of: neither could be
/// held to what was read.
pub(super) async fn tips(
    forge: &dyn RunForge,
    changes: &[ChangeRequest],
) -> Result<Vec<Option<String>>, String> {
    let mut tips = Vec::with_capacity(changes.len());
    for change in changes {
        let project = project_of(&change.reference).unwrap_or_default();
        let branch = forge.branch(project, &change.base).await.map_err(|error| {
            format!(
                "cannot read {}'s target {}: {error}",
                change.reference, change.base
            )
        })?;
        let tip = branch
            .map(|branch| branch.head)
            .filter(|tip| is_full_id(tip));
        if change.state == ChangeState::Merged {
            if change.merge_commit.is_none() {
                return Err(format!(
                    "the forge names no merge commit of merged {}",
                    change.reference
                ));
            }
        } else if tip.is_none() {
            return Err(format!(
                "the forge gives no commit id for {}'s target {}: the branch is gone or not readable",
                change.reference, change.base
            ));
        }
        tips.push(tip);
    }
    Ok(tips)
}
