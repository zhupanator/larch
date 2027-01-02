//! `loop-relocate` (#10130): a stopped loop whose epic's repository, or one
//! of its steps', has another name now goes on under it. The forge's own answer proves that both
//! names are one repository. The loop's `epic` file is written last, so until
//! then no larch starts a session of the loop. Broken off, the same command
//! does it all again: every part of it done twice changes nothing more.
//!
//! A pinned loop's own `loop-end` may be too old to end a session whose epic
//! it can't read, so a last session with no end is ended here first.

mod records;

use super::{
    LoopRelocateArgs, Outcome, Run, Verb,
    account::EpicAccount,
    all_file_names, allowance,
    binding::{Pace, epic_host, normalize_epic, with_forge},
    check_loop_pin, check_pin,
    cleaning::{self, CLONES},
    clone::{Git, failed},
    granting, installation,
    landing::MERGE_SENT,
    lasting,
    ledger::{self, LEDGER, RUN_TSV, Unread, ledger, read_pairs},
    lifting, locks,
    migrating::write_body,
    moving, posting, readers, real_path, recording, recovering,
    round_files::write_durable,
    unfinished, write_atomic,
};
use larch_adapters::{
    GitRemote, GitUrl, GixRepository, RemoteMutationRequest, runtime::LarchRuntime,
};
use larch_core::{
    RepositoryRead as _,
    implement_epic::{
        blocks::{self, parts},
        forge::{ForgeKind, Moved},
        inputs,
        landing::SentMerge,
        ledger::{loop_key, loop_name},
        lift::{disk, lift_settings},
        read_optional,
        relocation::{RELOCATIONS, Relocation, rename_project},
        shared_notes,
        table::{Step, project_of},
    },
};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

#[cfg(test)]
thread_local! {
    /// How many more writes a `loop-relocate` of this thread makes before it
    /// breaks off.
    static WRITES_LEFT: std::cell::Cell<Option<u32>> = const { std::cell::Cell::new(None) };
}

/// Break this thread's `loop-relocate` off after `writes` writes.
#[cfg(test)]
pub fn set_test_break(writes: Option<u32>) {
    WRITES_LEFT.set(writes);
}

/// Called after each write, where a test breaks off.
#[cfg_attr(
    not(test),
    expect(
        clippy::unnecessary_wraps,
        clippy::missing_const_for_fn,
        reason = "only a test breaks off here"
    )
)]
pub(super) fn wrote() -> Result<(), String> {
    #[cfg(test)]
    if let Some(left) = WRITES_LEFT.get() {
        if left <= 1 {
            return Err("broken off".to_owned());
        }
        WRITES_LEFT.set(Some(left - 1));
    }
    Ok(())
}

/// The names in `dir`, in order; none in one that is not there.
///
/// # Errors
/// Names a directory that can't be read: what it holds would keep the old name.
fn names_in(dir: &Path) -> Result<Vec<String>, String> {
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut names = all_file_names(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    names.sort();
    Ok(names)
}

/// The files of a loop or a run that stay as they are: what the operator
/// wrote, what was posted, and logs.
fn is_history(name: &str) -> bool {
    [RELOCATIONS, "words.tsv", "transcript", inputs::RENAMED_FILE].contains(&name)
        || Path::new(name)
            .extension()
            .is_some_and(|end| end == "log" || end == "lock")
        || name.starts_with("carried-log-")
        || name.ends_with("-brief.md")
}

/// The changes of name that the loop in `dir` records.
pub(super) fn relocations(dir: &Path) -> Result<Vec<Relocation>, String> {
    read_optional(&dir.join(RELOCATIONS))?.map_or_else(
        || Ok(Vec::new()),
        |text| Relocation::parse_all(&text).map_err(|why| format!("{}: {why}", dir.display())),
    )
}

/// The changes of name of a repository of `run`'s loop, in their order: from which
/// name to which.
///
/// # Errors
/// The loop's record of them can't be read.
pub fn moves(run: &Run) -> Result<Vec<(String, String)>, String> {
    let Some(dir) = lifting::loop_dir(run) else {
        return Ok(Vec::new());
    };
    let all = relocations(&dir)?.into_iter().filter(|one| one.done);
    Ok(all.map(|one| (one.from, one.to)).collect())
}

/// Refuse the loop in `dir` while its last `loop-relocate` is not done.
///
/// # Errors
/// Names the command that finishes it.
pub fn settled(dir: &Path) -> Result<(), String> {
    match relocations(dir)?.last() {
        Some(last) if !last.done => Err(format!(
            "the change of {} to {} broke off: the operator finishes it with `implement-epic loop-relocate --loop {} --from {} --to {}`",
            last.from,
            last.to,
            dir.display(),
            last.from,
            last.to
        )),
        _ => Ok(()),
    }
}

/// The loop `given` names: that directory, or the one beside it that it became.
fn found(given: &Path) -> Result<PathBuf, String> {
    if given.is_dir() {
        return real_path(given);
    }
    let none = || format!("{} is no loop directory", given.display());
    let parent = real_path(given.parent().ok_or_else(none)?)?;
    let was = parent.join(given.file_name().ok_or_else(none)?);
    let was = was.display().to_string();
    let beside = fs::read_dir(&parent).map_err(|error| format!("{}: {error}", parent.display()))?;
    for entry in beside {
        let dir = entry.map_err(|error| error.to_string())?.path();
        if dir.join(RELOCATIONS).is_file() && relocations(&dir)?.iter().any(|one| one.dir == was) {
            return Ok(dir);
        }
    }
    Err(none())
}

/// Ask the forge for `epic` by its old name, or for a change of `step`, a
/// step's repository, and have the answer show that the repository is `to` now.
fn proved(epic: &str, step: Option<&str>, to: &str) -> Result<u64, String> {
    let read = match step {
        None => ledger::read_epic(epic).map(|_| ()),
        // A moved repository answers so for any number.
        Some(project) => with_forge(epic, async |forge, _| {
            let change = match forge.kind() {
                ForgeKind::GitHub => format!("{project}#1"),
                ForgeKind::GitLab => format!("{project}!1"),
            };
            Ok(forge.read_change(&change).await)
        })?
        .map(|_| ())
        .map_err(|error| match error.moved {
            Some(place) => Unread::Moved(place),
            None => Unread::Failed(error.to_string()),
        }),
    };
    let epic = step.unwrap_or(epic);
    let place = match read {
        Err(Unread::Moved(place)) => place,
        Err(Unread::Failed(why)) => {
            return Err(format!(
                "nothing shows that the repository of {epic} is {to} now: {why}"
            ));
        }
        Ok(()) => {
            return Err(format!(
                "the forge still answers for {epic}: its repository has not moved, or its old name is another repository's by now, and then nothing shows that the run is {to}'s"
            ));
        }
    };
    match (&place.to, place.id) {
        (Some(now), Some(id)) if now == to => Ok(id),
        (Some(now), Some(id)) => Err(format!(
            "{} is {now} now (repository {id}), not {to}",
            place.from
        )),
        _ => Err(format!("{place}")),
    }
}

/// Refuse a loop in `dir` of `epic` that is not at rest: a job or an agent of
/// its runs that may still act, or approvals that a landing lifted. Its run
/// directories, and the number of a last session that is not concluded. One
/// is refused where only a `step`'s repository moved: any larch can read the
/// epic then, and end it.
fn at_rest(dir: &Path, epic: &str, step: bool) -> Result<(Vec<PathBuf>, Option<u32>), String> {
    let rows = ledger(dir)?;
    if !granting::protocol_two(dir) || rows.is_empty() {
        return Err(format!("{} holds no loop of protocol 2", dir.display()));
    }
    let open = rows.last().filter(|row| row.verdict == "-");
    if step && open.is_some() {
        return Err(format!(
            "the last session of the loop is not concluded: run `implement-epic loop-end --loop {}` first",
            dir.display()
        ));
    }
    let (mut roots, unread) = cleaning::roots_in(dir.parent().unwrap_or(dir), epic);
    if let Some(place) = unread.first() {
        return Err(format!(
            "larch cannot tell whether a run of {epic} still works: {place}"
        ));
    }
    // A loop of the epic is no run, whatever it is of.
    roots.retain(|root| !root.join(LEDGER).exists());
    for root in &roots {
        check_pin(root)?;
        let run = Run { dir: root.clone() };
        let (_, key) = run.session();
        let own: Vec<_> = rows.iter().filter(|row| row.id == key).cloned().collect();
        let acting = recovering::still_acting(&run, dir, &own)?;
        if !acting.is_empty() {
            return Err(format!(
                "the run in {} is not at rest: {}. Wait for each, or stop the jobs with `implement-epic stop-jobs --run {}`",
                root.display(),
                acting.join("; "),
                root.display()
            ));
        }
    }
    let lifted = lift_settings(super::bindings::env)
        .and_then(|settings| disk::unrestored(&settings.state_dir, None))
        .map_err(|why| format!("larch cannot tell whether an approval restoration is outstanding ({why}): run `implement-epic approvals restore`"))?;
    if !lifted.is_empty() {
        return Err(
            "an approval restoration is outstanding: run `implement-epic approvals restore` first"
                .to_owned(),
        );
    }
    Ok((roots, open.map(|row| row.session)))
}

/// The newest of the runs in `roots` with a directory of each step, by the
/// step's name: a continuation takes on what the run before it left.
fn newest_runs(roots: &[PathBuf]) -> Result<BTreeMap<String, &Path>, String> {
    let mut runs: Vec<_> = roots
        .iter()
        .map(|root| (read_pairs(&root.join(RUN_TSV)).remove("started"), root))
        .collect();
    runs.sort();
    let mut newest = BTreeMap::new();
    for (_, root) in runs {
        for step in names_in(&root.join("steps"))? {
            newest.insert(step, root.as_path());
        }
    }
    Ok(newest)
}

/// Refuse a live landing in one of `roots`, and a write of another repository
/// than the moved one, `one`, that a step has not settled: its forge still
/// answers for it. One of the moved repository can be settled under the new
/// name alone, so it is kept, and its line says by what. With `begun`, the
/// refusals but that of a landing were made before the first change.
fn unsettled(roots: &[PathBuf], one: &Relocation, begun: bool) -> Result<Vec<String>, String> {
    for root in roots {
        for step in names_in(&root.join("steps"))? {
            let lock = root.join("steps").join(&step).join("landing.lock");
            if read_optional(&lock)?.is_some_and(|line| locks::held(&line)) {
                return Err(format!(
                    "a landing of step {step} runs: {} is held. Wait for its end",
                    lock.display()
                ));
            }
        }
    }
    let moved = |name: &str| {
        project_of(name).is_some_and(|own| [one.from.as_str(), one.to.as_str()].contains(&own))
    };
    let now = |name: &str| rename_project(name, &one.from, &one.to);
    let mut kept = Vec::new();
    for (step, root) in newest_runs(roots)? {
        let run = Run {
            dir: root.to_owned(),
        };
        let table = run.saved_table()?;
        let Some(row) = table.get(&step) else {
            continue;
        };
        let dir = root.join("steps").join(&step);
        // What is open, whether the moved repository has it, and what settles it.
        let mut open = Vec::new();
        if !row.state.is_finished() {
            if let Some(line) = read_optional(&dir.join(MERGE_SENT))? {
                let sent = SentMerge::parse(&line)
                    .ok_or_else(|| format!("{}: no sent merge", dir.join(MERGE_SENT).display()))?;
                open.push((
                    format!("the merge sent for {}", now(&sent.pr)),
                    moved(&sent.pr),
                    "run `land`, which checks it first".to_owned(),
                ));
            }
            for post in posting::unknown_posts(&dir)? {
                open.push((
                    format!("the post of {} on {}", post.file, now(&post.pr)),
                    moved(&post.pr),
                    post.again.to_owned(),
                ));
            }
        }
        // One of a finished step may have saved its end, and not its receipt.
        if let Some(record) = unfinished::outstanding(&run, row)? {
            let its = |row: &Step| row.issue.iter().chain(&row.mr).any(|name| moved(name));
            let verb = if record.landing.is_some() {
                "land-record"
            } else {
                "record"
            };
            open.push((
                format!("the recording of its `{}` result", record.verdict),
                record.rows.iter().any(its),
                format!("run `{verb}` again"),
            ));
        }
        for (what, own, act) in open {
            if own {
                kept.push(format!(
                    "kept\t{step}\t{what} is not settled: under the new name, {act}"
                ));
            } else if !begun {
                return Err(format!(
                    "{what}, of step {step}, is not settled, and its repository has not moved: {act}, for the run in {}",
                    root.display()
                ));
            }
        }
    }
    Ok(kept)
}

/// The text of the file at `path`. `None` for what is no file, or no text.
fn text_of(path: &Path) -> Result<Option<String>, String> {
    let failed = |error: std::io::Error| format!("{}: {error}", path.display());
    if !fs::symlink_metadata(path).map_err(failed)?.is_file() {
        return Ok(None);
    }
    Ok(String::from_utf8(fs::read(path).map_err(failed)?).ok())
}

/// One `loop-relocate`: what it changes, and whether it does.
struct Change {
    one: Relocation,
    /// The loop's directory from now on.
    dir: PathBuf,
    write: bool,
    /// An earlier call broke off.
    begun: bool,
    /// The last session, when it has no end.
    unended: Option<u32>,
    lines: Vec<String>,
}

impl Change {
    fn renamed(&self, text: &str) -> String {
        shared_notes::rewritten(text, |text| {
            // The directory first: its name spells the project another way.
            let text = text.replace(&self.one.dir, &self.dir.display().to_string());
            rename_project(&text, &self.one.from, &self.one.to)
        })
    }

    /// Put `change` of the file at `path` in its place, when it differs. A file
    /// that is no text names no project.
    fn file(&mut self, path: &Path, change: impl Fn(&Self, &str) -> String) -> Result<(), String> {
        let Some(text) = text_of(path)? else {
            if path.ends_with(readers::PUBLISHED) && !path.is_symlink() {
                eprintln!("{} keeps the old name: it is no text", path.display());
            }
            return Ok(());
        };
        let now = change(self, &text);
        if now != text {
            self.lines.push(format!("file\t{}", path.display()));
            if self.write {
                match path.parent().filter(|_| path.ends_with(readers::PUBLISHED)) {
                    Some(dir) => {
                        write_durable(dir, readers::PUBLISHED, now.as_bytes(), None)?;
                    }
                    None => write_atomic(path, &now)?,
                }
                wrote()?;
            }
        }
        Ok(())
    }

    /// The files in `dir` itself that are no history. Its `epic` file is left
    /// for the caller's last write.
    fn files_in(&mut self, dir: &Path) -> Result<(), String> {
        for name in names_in(dir)? {
            if name == readers::PUBLISHED {
                self.file(&dir.join(name), |own, text| {
                    readers::changed(text, |body| own.text(body))
                })?;
            } else if name != "epic" && !is_history(&name) {
                self.file(&dir.join(name), Self::text)?;
            }
        }
        Ok(())
    }

    /// `text` of a loop's or a run's own file. Of an epic's description only
    /// the blocks change, as on the forge.
    fn text(&self, text: &str) -> String {
        if blocks::read_block(text, "state").is_some() {
            self.body(text).unwrap_or_else(|_| self.renamed(text))
        } else {
            self.renamed(text)
        }
    }

    /// An epic's description with its blocks changed, and its prose not.
    fn body(&self, body: &str) -> Result<String, String> {
        let mut body = body.to_owned();
        for name in ["plan", "state", "continuation"] {
            if let Some(content) = blocks::read_block(&body, name) {
                body = blocks::write_block(&body, name, Some(&self.renamed(&content)))?;
            }
        }
        Ok(body)
    }

    /// The run in `root`: its own files, and of each step what the next
    /// session acts on. Round records, posted text and logs stay as they are. The
    /// records of its review are changed before ([`Self::reviews`]).
    /// `roots` are all of the epic's runs.
    fn run(&mut self, root: &Path, roots: &[PathBuf]) -> Result<(), String> {
        let names = root.join(inputs::RENAMED_FILE);
        let text = read_optional(&names)?.unwrap_or_default();
        let one = &self.one;
        let now = inputs::with_renamed(&text, &one.from, &one.to, one.id);
        if now != text && self.write {
            write_atomic(&names, &now)?;
            wrote()?;
        }
        let steps = root.join("steps");
        for name in names_in(&steps)? {
            let step = steps.join(&name);
            // A recorded hand-back is known by its digest, in each run.
            let receipts: Vec<_> = roots
                .iter()
                .map(|root| root.join("steps").join(&name))
                .collect();
            if step.join("handback.md").is_file() && !recording::is_recorded(&step, &receipts)? {
                self.operation(&step)?;
                self.handback(&step.join("handback.md"))?;
            }
            self.recording(&step)?;
            for name in names_in(&step)? {
                if name == MERGE_SENT || name.starts_with("round-") {
                    self.file(&step.join(&name), Self::renamed)?;
                }
            }
            for post in names_in(&step.join(posting::DIR))? {
                let record = step.join(posting::DIR).join(post).join("record.json");
                if record.is_file() {
                    self.file(&record, Self::posted_to)?;
                }
            }
            for clone in names_in(&step.join(CLONES))? {
                self.origin(&step.join(CLONES).join(clone))?;
            }
        }
        // Its `epic` file last: until then it is still found by the old name.
        self.files_in(root)?;
        self.file(&root.join("epic"), Self::renamed)
    }

    /// The hand-back at `path`, which keeps its time: larch tells by it what
    /// was recorded since.
    fn handback(&mut self, path: &Path) -> Result<(), String> {
        let failed = |error: std::io::Error| format!("{}: {error}", path.display());
        let written = fs::metadata(path)
            .and_then(|meta| meta.modified())
            .map_err(failed)?;
        self.file(path, Self::renamed)?;
        if !self.write {
            return Ok(());
        }
        fs::File::options()
            .write(true)
            .open(path)
            .and_then(|file| file.set_modified(written))
            .map_err(failed)
    }

    /// The unfinished recording in the step directory `step`, its copy last:
    /// broken off between the two, its digest is the changed copy's.
    fn recording(&mut self, step: &Path) -> Result<(), String> {
        if unfinished::read(step)?.is_none() {
            return Ok(());
        }
        let copy = step.join(unfinished::HANDBACK_COPY);
        let text = read_optional(&copy)?.unwrap_or_default();
        // It was read just now, so it has the form of one.
        self.file(&step.join(unfinished::RECORDING), |change, record| {
            unfinished::renamed(record, &text, &|text| change.renamed(text))
                .unwrap_or_else(|_| record.to_owned())
        })?;
        if copy.is_file() {
            self.file(&copy, Self::renamed)?;
        }
        Ok(())
    }

    /// Give the loop's last session, number `n`, the `broken` end of a move,
    /// which stops the loop. The command to go on is kept before the end is: a
    /// break between the two leaves the session open, and it is ended again.
    fn conclude(&mut self, dir: &Path, epic: &str, n: u32, pace: &Pace) -> Result<(), String> {
        self.lines.push(format!(
            "conclude\tsession {n} has no end: it gets a `broken` one, which stops the loop"
        ));
        if !self.write {
            return Ok(());
        }
        let moved = Moved {
            from: self.one.from.clone(),
            id: Some(self.one.id),
            to: Some(self.one.to.clone()),
        };
        let keep = |lines: &[String]| {
            let lines = super::urgent::resumed(dir, lines.to_vec());
            write_atomic(&dir.join("resume"), &allowance::kept_command(epic, &lines))?;
            wrote()
        };
        ledger::conclude_moved(dir, &moved, pace, &keep)?;
        wrote()
    }

    /// A post's record with its PR under the new name, its text as it was.
    fn posted_to(&self, record: &str) -> String {
        let pr = |project: &str, sign| format!("\"pr\": \"{project}{sign}");
        ['#', '!'].iter().fold(record.to_owned(), |record, sign| {
            record.replace(&pr(&self.one.from, sign), &pr(&self.one.to, sign))
        })
    }

    /// `origin` of the clone in `dir`.
    fn origin(&mut self, dir: &Path) -> Result<(), String> {
        if fs::symlink_metadata(dir).map_or(true, |meta| !meta.is_dir()) {
            return Ok(());
        }
        // What is no whole repository is never gone on with.
        let Ok(repository) = GixRepository::open(dir) else {
            return Ok(());
        };
        let remotes = repository
            .remotes()
            .map_err(|error| format!("{}: {error}", dir.display()))?;
        let url = remotes
            .into_iter()
            .find(|remote| remote.name == b"origin")
            .and_then(|remote| remote.fetch_url)
            .and_then(|url| String::from_utf8(url).ok());
        let Some(url) = url else { return Ok(()) };
        let now = rename_project(&url, &self.one.from, &self.one.to);
        if now == url {
            return Ok(());
        }
        self.lines.push(format!("origin\t{}", dir.display()));
        if !self.write {
            return Ok(());
        }
        let request = RemoteMutationRequest::SetUrl {
            name: GitRemote::new("origin").map_err(|error| error.to_string())?,
            url: GitUrl::new(&now).map_err(|error| error.to_string())?,
        };
        let git = Git::new(dir);
        let runtime = LarchRuntime::current_thread().map_err(|error| error.to_string())?;
        runtime.block_on(async {
            git.cli()?
                .remote_mutation(request, &git.cancellation)
                .await
                .map(|_| ())
                .map_err(|error| failed("set the clone's origin", &error))
        })
    }

    /// Whether the description of `epic`, its present reference, still has the
    /// old name in a block; with `write` it is changed there.
    fn epic(&self, epic: &str, write: bool) -> Result<bool, String> {
        with_forge(epic, async |forge, _| {
            let view = forge.read_epic(epic).await.map_err(|why| why.to_string())?;
            let whole = parts::unfold(forge, epic, &view.body).await?;
            let now = self.body(&whole)?;
            let differs = now != whole;
            if differs && write {
                let now = blocks::public_body(&now)?;
                write_body(forge, epic, &view.body, &now).await?;
            }
            Ok(differs)
        })
    }

    /// Record `self.one` as the last relocation of the loop in `dir`.
    fn record(&self, dir: &Path) -> Result<(), String> {
        let mut all = relocations(dir)?;
        if all.last().is_some_and(|last| !last.done) {
            all.pop();
        }
        all.push(self.one.clone());
        let text: String = all.iter().map(Relocation::line).collect();
        write_atomic(&dir.join(RELOCATIONS), &text)?;
        wrote()
    }
}

fn key_of(epic: &str) -> Result<String, String> {
    Ok(loop_key(&epic_host(epic)?, epic))
}

/// `loop-relocate --loop <dir> [--from <owner/repo>] --to <owner/repo>`.
///
/// # Errors
/// Refuses a repository that is not proved to be the epic's, a loop that is
/// not at rest or has a write that is to be settled first, and a loop or an
/// account there already under the new name.
pub fn relocate(args: &LoopRelocateArgs, pace: &Pace) -> Verb {
    let dir = found(&args.dir)?;
    check_loop_pin(&dir)?;
    let to = args.to.as_str();
    let last = relocations(&dir)?.pop();
    let open = last.filter(|one| !one.done);
    let given = args.from.as_deref();
    let other = |one: &Relocation| one.to != to || given.is_some_and(|from| from != one.from);
    if let Some(one) = open.as_ref().filter(|one| other(one)) {
        return Err(format!(
            "a change of {} to {} broke off: finish it first with `--from {} --to {}`",
            one.from, one.to, one.from, one.to
        ));
    }
    let named = fs::read_to_string(dir.join("epic")).unwrap_or_default();
    let named = named.trim();
    if named.is_empty() {
        return Err(format!("{} names no epic", dir.join("epic").display()));
    }
    // A GitLab epic is a group's: only its steps have a repository.
    let project = project_of(named);
    let from = open.as_ref().map(|one| one.from.as_str());
    let from = from.or(given).or(project).ok_or_else(|| {
        format!("{named} is in no repository: say which step's repository moved with `--from`")
    })?;
    let step = (project != Some(from) && project != Some(to)).then_some(from);
    let (epic, now) = match project {
        Some(project) if step.is_none() => {
            let number = &named[project.len()..];
            (
                format!("{from}{number}"),
                normalize_epic(&format!("{to}{number}"))?,
            )
        }
        _ => (named.to_owned(), named.to_owned()),
    };
    let done = relocations(&dir)?
        .iter()
        .any(|one| one.from == from && one.to == to);
    if open.is_none() && (project == Some(to) || (step.is_some() && done)) {
        // A stop may have come between the two records of it.
        lasting::to_move(&dir, (&key_of(&epic)?, &key_of(&now)?))?;
        lasting::note_moves(&dir, !args.dry_run)?;
        return Ok(Outcome::ok(vec![format!("relocated already\t{now}")]));
    }
    let target = dir.with_file_name(loop_name(&loop_key(&epic_host(&now)?, &now)));
    if target != dir && target.exists() {
        return Err(format!(
            "{} is a loop of {now} already: a run goes on in one loop only. Nothing was changed.",
            target.display()
        ));
    }
    let act = || {
        let one = match &open {
            // Proved before anything was changed.
            Some(one) => one.clone(),
            None => Relocation {
                dir: dir.display().to_string(),
                from: from.to_owned(),
                to: to.to_owned(),
                id: proved(&epic, step, to)?,
                done: false,
            },
        };
        let begun = open.is_some();
        // Another loop may have recorded more since: they agree before anything changes.
        lasting::note_moves(&dir, false)?;
        let (mut roots, unended) = at_rest(&dir, &epic, step.is_some())?;
        if begun && step.is_none() {
            roots.extend(at_rest(&dir, &now, false)?.0);
        }
        let kept = unsettled(&roots, &one, begun)?;
        let mut change = Change {
            one,
            dir: target.clone(),
            write: !args.dry_run,
            begun,
            unended,
            lines: vec![step.map_or_else(
                || format!("relocate\t{epic}\t{now}"),
                |from| format!("relocate\t{from}\t{to}"),
            )],
        };
        change.lines.extend(kept);
        change.all(&dir, (&epic, &now), &roots, pace)?;
        Ok(change.lines)
    };
    let lines = moving::locked(&epic, &dir, false, pace, || {
        if step.is_some() {
            act()
        } else {
            moving::locked(&now, &dir, false, pace, act)
        }
    })?;
    Ok(Outcome::ok(lines))
}

impl Change {
    /// All of it, for the loop now in `dir`: `epic`, its old reference, is `now`.
    fn all(
        &mut self,
        dir: &Path,
        (epic, now): (&str, &str),
        roots: &[PathBuf],
        waits: &Pace,
    ) -> Result<(), String> {
        // Read before the first write, as every refusal is.
        if self.epic(now, false)? {
            self.lines.push(format!("epic\t{now}"));
        }
        let accounts = (EpicAccount::of_epic(epic)?, EpicAccount::of_epic(now)?);
        if epic != now && accounts.0.moves_to(&accounts.1, self.begun)? {
            self.lines.push(format!("account\t{now}"));
        }
        let records = lasting::to_move(dir, (&key_of(epic)?, &key_of(now)?))?;
        if !self.begun
            && let Some((from, to)) = &records
            && lasting::broke_off((from, to))?
        {
            return Err(format!(
                "{} holds records already, and no relocation was begun that put them there: those of this loop aren't in {}",
                to.display(),
                from.display()
            ));
        }
        if let Some(n) = self.unended {
            self.conclude(dir, epic, n, waits)?;
        }
        self.lines.push(format!("loop\t{}", self.dir.display()));
        let mut place = dir.to_path_buf();
        if self.write {
            // Before anything is written where they were.
            if self.begun
                && let Some((from, to)) = &records
                && lasting::broke_off((from, to))?
            {
                lasting::relocate(dir, (from, to))?;
            }
            lasting::note_moves(dir, true)?;
            self.record(dir)?;
            if *dir != self.dir {
                fs::rename(dir, &self.dir)
                    .map_err(|error| format!("{}: {error}", dir.display()))?;
                wrote()?;
            }
            place.clone_from(&self.dir);
            if let Some((from, to)) = &records {
                lasting::relocate(&place, (from, to))?;
                wrote()?;
            }
        }
        self.reviews(roots, &place)?;
        for root in roots {
            self.run(root, roots)?;
        }
        self.files_in(&place)?;
        if let Some(words) = lasting::all_words(&place) {
            let named = |error: std::io::Error| format!("{}: {error}", words.display());
            match fs::read_dir(&words) {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                runs => {
                    for run in runs.map_err(named)? {
                        self.files_in(&run.map_err(named)?.path())?;
                    }
                }
            }
        }
        if !self.write {
            self.lines.push("nothing was changed".to_owned());
            return Ok(());
        }
        let own = self.dir.display().to_string();
        let dirs = (self.one.dir.as_str(), own.as_str());
        // Under a step's repository the epic, and what goes by it, keep theirs.
        if epic != now {
            moving::relocate(epic, now, dirs)?;
            wrote()?;
            installation::relocate(epic, now, dirs)?;
            wrote()?;
            accounts.0.relocate(&accounts.1)?;
            wrote()?;
        }
        self.epic(now, true)?;
        wrote()?;
        self.file(&place.join("epic"), Self::renamed)?;
        self.one.done = true;
        self.record(&place)?;
        lasting::note_moves(&place, true)?;
        let resume = read_optional(&place.join("resume"))?.unwrap_or_default();
        let resume = resume.trim();
        self.lines.push(if resume.is_empty() {
            format!("resume\t/implement-epic {now}")
        } else {
            format!("resume\t{resume}")
        });
        Ok(())
    }
}
