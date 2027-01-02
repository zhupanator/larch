//! `continuation-read` under protocol 2 (#9168): carry the step files a
//! continuation names from earlier runs on this machine, then report each
//! carried hand-back the epic's state never recorded.
//!
//! Every file is planned first, under the provenance checks of rule 6, and
//! copied only when no check refused: a refusal copies nothing.

use super::{
    Outcome, Run, Verb, all_file_names, argument,
    cleaning::CLONES,
    file_names,
    ledger::{RUN_TSV, read_pairs},
    leftover::LEFTOVER,
    posting, read_file,
    recording::{RECORDED, REFUSED},
    recovering::CLONES_LEFT,
    round_files::{
        CARRIED, RoundLock, listable, lock_seconds, mend_carried, write_carried, write_durable,
    },
    steps::{HANDBACK_RECORDED, check_continuation_for, skill_agent},
    unfinished::{KEPT_HERE, stands},
    write_atomic,
};
use larch_core::implement_epic::{
    continuation::{Named, never_carried, trim_recorded},
    handback::{
        recording::{self, digest, records},
        v2::{parse_owner_v2, prepare},
    },
    panel_sessions, protocol, read_optional_file,
    reports::HANDBACK_LEDGER,
    skill_step,
    table::{StepKind, StepState, one_line},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    time::SystemTime,
};

/// The continuation the run read, kept whole.
pub const CONTINUED: &str = "continued.md";

/// The epic's continuation as `start-run` read it.
pub const EPIC_CONTINUATION: &str = "continuation-epic.md";

/// A step's log, which an earlier run's is joined to.
const LOG: &str = "log.md";
/// Begins the line of a hand-back that the state doesn't have yet.
const AHEAD: &str = "ahead ";

/// The run file with every line of the logs carried into the log of `step`: a
/// recovery carries them one at a time, and each stays before the run's own
/// lines. It is no file of the step, so no later run takes it over.
pub(super) fn carried_log(step: &str) -> String {
    format!("carried-log-{step}.md")
}

/// One file to carry.
struct Copy {
    step: String,
    /// The path in the step's directory.
    rel: String,
    bytes: Vec<u8>,
    modified: SystemTime,
}

/// One run directory's plan: its copies and its anomaly lines.
struct Source {
    dir: PathBuf,
    copies: usize,
    notes: Vec<String>,
}

/// A step's subdirectories that are never carried (rule 6): its worker
/// clones, those of an agent that fell silent, what was saved of them, and its bgjob process-control files.
const NEVER_CARRIED_DIRS: [&str; 4] = [CLONES, CLONES_LEFT, LEFTOVER, "bgjob"];

/// Whether a path in a step's directory goes through `NEVER_CARRIED_DIRS`, in
/// any letter case.
fn in_never_carried_dir(rel: &str) -> bool {
    rel.split('/').next().is_some_and(|first| {
        NEVER_CARRIED_DIRS
            .iter()
            .any(|dir| dir.eq_ignore_ascii_case(first))
    })
}

fn refused(path: &Path, why: &str) -> String {
    format!("continuation-read: {}: {why}", path.display())
}

fn modified(path: &Path) -> Result<SystemTime, String> {
    fs::metadata(path)
        .and_then(|meta| meta.modified())
        .map_err(|error| format!("{}: {error}", path.display()))
}

/// Refuse a symlink at any component of `path` below `base`.
fn no_symlink_below(base: &Path, path: &Path) -> Result<(), String> {
    let mut at = base.to_path_buf();
    for part in path.strip_prefix(base).unwrap_or(path).components() {
        at.push(part);
        if fs::symlink_metadata(&at).is_ok_and(|meta| meta.file_type().is_symlink()) {
            return Err(refused(&at, "a symlink"));
        }
    }
    Ok(())
}

/// The plan of every copy, across the run directories in the order the
/// continuation first names them.
struct Plan<'a> {
    run: &'a Run,
    copies: Vec<Copy>,
    /// Whether a newer file replaces the run's own.
    newer: bool,
    /// With `newer`, whether the hand-back is brought, whatever the age of the
    /// run's own, or left.
    handback: bool,
}

impl Plan<'_> {
    /// Plan one file, unless it is never carried, the run has it already
    /// (with `newer`, as new a one), or an earlier directory gave it (a
    /// `conflict` when the bytes differ). A writer record that says its answer
    /// is owed goes as the file that says so where it can be written (#9525).
    fn file(
        &mut self,
        source: &mut Source,
        step: &str,
        rel: &str,
        path: &Path,
        before: Option<jiff::Timestamp>,
    ) -> Result<(), String> {
        let owed = match (panel_sessions::written_answer(rel), path.parent()) {
            (Some(file), Some(dir)) => posting::owed_by_record(dir, file)?
                .map(|writer| (posting::owed_file(file), writer.text().into_bytes())),
            _ => None,
        };
        let rel = owed.as_ref().map_or(rel, |(owed, _)| owed);
        let name = rel.rsplit('/').next().unwrap_or(rel);
        // A mark of a record the broken session's checkpoint may not hold.
        // A hand-back that isn't asked for is accounted for where it is.
        let left = name == HANDBACK_RECORDED || rel == "handback.md" && !self.handback;
        if never_carried(name) || self.newer && left {
            return Ok(());
        }
        let mut bytes = match &owed {
            Some((_, text)) => text.clone(),
            None => fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?,
        };
        if name == RECORDED {
            let text = String::from_utf8(bytes)
                .map_err(|_| format!("{}: the text is not valid UTF-8", path.display()))?;
            match before.and_then(|time| trim_recorded(&text, time)) {
                Some(kept) => bytes = kept.into_bytes(),
                None => return Ok(()),
            }
        }
        if rel == LOG {
            return self.log(source, step, path, bytes);
        }
        if let Some(first) = self
            .copies
            .iter()
            .find(|copy| copy.step == step && copy.rel == rel)
        {
            if first.bytes != bytes {
                source
                    .notes
                    .push(format!("conflict {step}/{rel} {}", source.dir.display()));
            }
            return Ok(());
        }
        let own = self.run.dir.join("steps").join(step).join(rel);
        let time = modified(path)?;
        if fs::symlink_metadata(&own).is_ok() {
            // A recovery brings the hand-back whatever the age of the one it
            // replaces, which is accounted for, and replaces none moved aside.
            let replaces = self.newer
                && !moved_aside(name)
                && (rel == "handback.md" || modified(&own)? < time);
            if !replaces {
                // Nothing is lost of a file the run has the bytes of.
                if self.newer && fs::read(&own).ok().as_ref() != Some(&bytes) {
                    source.notes.push(format!(
                        "kept {step}/{} {}",
                        one_line(rel),
                        source.dir.display()
                    ));
                }
                return Ok(());
            }
        }
        if !listable(rel) {
            return Err(refused(path, "its name has a line break"));
        }
        self.copies.push(Copy {
            step: step.to_owned(),
            rel: rel.to_owned(),
            bytes,
            modified: time,
        });
        source.copies += 1;
        Ok(())
    }

    /// Plan the log of `step` at `path`, which has `bytes`, joined with the
    /// logs the earlier directories gave (#10077). It counts as a copy unless
    /// the run's own, which it may have written to first, or a planned one has
    /// each of its lines.
    fn log(
        &mut self,
        source: &mut Source,
        step: &str,
        path: &Path,
        bytes: Vec<u8>,
    ) -> Result<(), String> {
        let mut time = modified(path)?;
        let own = self.run.dir.join("steps").join(step).join(LOG);
        let mut new = true;
        if own.is_file() {
            new = !self.own_has(step, &bytes)?;
            time = time.max(modified(&own)?);
        }
        let planned = self
            .copies
            .iter_mut()
            .find(|copy| copy.step == step && copy.rel == LOG);
        if let Some(first) = planned {
            if has_lines(&first.bytes, &bytes) {
                return Ok(());
            }
            // Neither is the run's own: only their times order them.
            first.bytes = joined_log(
                &String::from_utf8_lossy(&first.bytes),
                &String::from_utf8_lossy(&bytes),
                |_, _| false,
            )
            .into_bytes();
            first.modified = first.modified.max(time);
        } else {
            self.copies.push(Copy {
                step: step.to_owned(),
                rel: LOG.to_owned(),
                bytes,
                modified: time,
            });
        }
        source.copies += usize::from(new);
        Ok(())
    }

    /// Whether the run's own log of `step` is there and has each line of `log`.
    fn own_has(&self, step: &str, log: &[u8]) -> Result<bool, String> {
        let own = self.run.dir.join("steps").join(step).join(LOG);
        if !own.is_file() {
            return Ok(false);
        }
        let has = fs::read(&own).map_err(|error| format!("{}: {error}", own.display()))?;
        Ok(has_lines(&has, log))
    }

    /// The log `own` of a step of the run with the earlier runs', `theirs`.
    /// Its lines that are also in `carried` are no lines of the run's own.
    fn joined(&self, own: &Path, theirs: &[u8], carried: &str) -> Result<Vec<u8>, String> {
        let own = fs::read(own).map_err(|error| format!("{}: {error}", own.display()))?;
        let started = read_pairs(&self.run.dir.join(RUN_TSV))
            .get("started")
            .and_then(|time| time.parse().ok());
        let text = |bytes| String::from_utf8_lossy(bytes).into_owned();
        let carried: BTreeSet<&str> = carried.lines().collect();
        let of_run = |line: &str, time| time >= started && !carried.contains(line);
        Ok(joined_log(&text(theirs), &text(&own), of_run).into_bytes())
    }

    /// Add the lines of `log`, about to be carried into the log of `step`, to
    /// its [`carried_log`]: all the lines there now.
    fn keep_carried(&self, step: &str, log: &[u8]) -> Result<String, String> {
        let name = carried_log(step);
        let mut kept = self.run.read_kept(&name)?;
        if !has_lines(kept.as_bytes(), log) {
            kept = joined_log(&kept, &String::from_utf8_lossy(log), |_, _| false);
            self.run.write(&name, &kept)?;
        }
        Ok(kept)
    }

    /// Plan every file under `dir`, subdirectories too, refusing a symlink.
    fn walk(
        &mut self,
        source: &mut Source,
        step: &str,
        prefix: &str,
        dir: &Path,
        before: Option<jiff::Timestamp>,
    ) -> Result<(), String> {
        let mut entries: Vec<_> = fs::read_dir(dir)
            .map_err(|error| format!("{}: {error}", dir.display()))?
            .collect::<Result<_, _>>()
            .map_err(|error| format!("{}: {error}", dir.display()))?;
        entries.sort_by_key(fs::DirEntry::file_name);
        for entry in entries {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            let rel = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}/{name}")
            };
            if in_never_carried_dir(&rel) {
                continue;
            }
            let kind = fs::symlink_metadata(&path)
                .map_err(|error| format!("{}: {error}", path.display()))?
                .file_type();
            if kind.is_symlink() {
                return Err(refused(&path, "a symlink"));
            }
            if kind.is_dir() {
                if !never_carried(&name) {
                    self.walk(source, step, &rel, &path, before)?;
                }
            } else {
                self.file(source, step, &rel, &path, before)?;
            }
        }
        Ok(())
    }

    /// Plan one run directory's named files, then its named step directories.
    fn source(
        &mut self,
        root: &Path,
        real_root: &Path,
        name: &str,
        named: &[&Named],
    ) -> Result<Option<Source>, String> {
        let dir = root.join(name);
        let mut source = Source {
            dir: dir.clone(),
            copies: 0,
            notes: Vec::new(),
        };
        match fs::symlink_metadata(&dir) {
            Err(_) => {
                source.notes.push(format!("absent {}", dir.display()));
                return Ok(Some(source));
            }
            Ok(meta) if meta.file_type().is_symlink() => return Err(refused(&dir, "a symlink")),
            Ok(_) => {}
        }
        let real = fs::canonicalize(&dir).map_err(|error| refused(&dir, &error.to_string()))?;
        if !real.starts_with(real_root) {
            return Err(refused(&dir, "it resolves outside the run root"));
        }
        if !dir.join(RUN_TSV).is_file() {
            return Ok(None);
        }
        let epic = self.run.epic();
        let their_epic = read_pairs(&dir.join(RUN_TSV))
            .remove("epic")
            .unwrap_or_default();
        if their_epic != epic {
            return Err(refused(
                &dir.join(RUN_TSV),
                &format!("its epic is `{their_epic}`, not this run's `{epic}`"),
            ));
        }
        let earlier = Run { dir: dir.clone() };
        let mut recorded: Vec<String> = earlier
            .table()
            .map_err(|why| refused(&dir, &why))?
            .steps
            .into_iter()
            .map(|step| step.name)
            .collect();
        // A work outside steps (#9184) is the run's when its directory is.
        recorded.extend(earlier.work_keys());
        let before = modified(&dir.join("epic.md"))
            .ok()
            .and_then(|time| jiff::Timestamp::try_from(time).ok());
        for path in named {
            let step_dir = dir.join("steps").join(&path.step);
            if !recorded.contains(&path.step) {
                return Err(refused(&step_dir, "the run records no such step"));
            }
            if path.path.is_empty() || in_never_carried_dir(&path.path) {
                continue;
            }
            let file = step_dir.join(&path.path);
            no_symlink_below(&dir, &file)?;
            match fs::symlink_metadata(&file) {
                Err(_) => source.notes.push(format!(
                    "missing {}/{} {}",
                    path.step,
                    path.path,
                    dir.display()
                )),
                Ok(meta) if meta.is_dir() => {
                    self.walk(&mut source, &path.step, &path.path, &file, before)?;
                }
                Ok(_) => self.file(&mut source, &path.step, &path.path, &file, before)?,
            }
        }
        for path in named.iter().filter(|path| path.path.is_empty()) {
            let step_dir = dir.join("steps").join(&path.step);
            no_symlink_below(&dir, &step_dir)?;
            if step_dir.is_dir() {
                self.walk(&mut source, &path.step, "", &step_dir, before)?;
            }
        }
        Ok(Some(source))
    }

    /// Copy every planned file, keeping its time. A step's `carried` lists
    /// all its copies before the first is there, so a copy cut short at any
    /// point leaves no file that passes for this run's own. Gives a `rebuilt`
    /// line for each list that could not be read.
    fn copy(&self) -> Result<Vec<String>, String> {
        let mut lines = Vec::new();
        let mut by_step: BTreeMap<&str, Vec<&Copy>> = BTreeMap::new();
        for copy in &self.copies {
            if copy.rel == LOG && self.own_has(&copy.step, &copy.bytes)? {
                continue;
            }
            by_step.entry(&copy.step).or_default().push(copy);
        }
        for (step, copies) in by_step {
            let dir = self.run.item_dir(step)?;
            let who = format!("continuation-read of {step}");
            let _lock = RoundLock::take(&dir, &who, lock_seconds()?)?;
            let (mut listed, mended) = mend_carried(&dir)?;
            lines.extend(mended.map(|why| format!("rebuilt {step}/{CARRIED} {why}")));
            for copy in &copies {
                if !listed.contains(&copy.rel) {
                    listed.push(copy.rel.clone());
                }
            }
            write_carried(&dir, &listed)?;
            for copy in copies {
                let own = dir.join(&copy.rel);
                let mut joined = None;
                if copy.rel == LOG {
                    let carried = self.keep_carried(step, &copy.bytes)?;
                    if own.is_file() {
                        joined = Some(self.joined(&own, &copy.bytes, &carried)?);
                    }
                }
                let bytes = joined.as_ref().unwrap_or(&copy.bytes);
                write_durable(&dir, &copy.rel, bytes, Some(copy.modified))?;
            }
        }
        Ok(lines)
    }
}

/// Whether the log `log` has each line of `other`.
fn has_lines(log: &[u8], other: &[u8]) -> bool {
    let lines = |bytes| -> BTreeSet<String> {
        let text = String::from_utf8_lossy(bytes);
        text.lines().map(str::to_owned).collect()
    };
    lines(log).is_superset(&lines(other))
}

/// A step's log `own` with the log `theirs` of the earlier runs: every line of
/// the earlier runs in the order of their times, then the run's own, each once.
/// `of_run` tells from a line of `own` and its time whether it is the run's. A
/// line with no time stays under the one before it.
fn joined_log(
    theirs: &str,
    own: &str,
    of_run: impl Fn(&str, Option<jiff::Timestamp>) -> bool,
) -> String {
    let known: BTreeSet<&str> = theirs.lines().collect();
    let mut lines = Vec::new();
    for (of_own, text) in [(false, theirs), (true, own)] {
        let mut key = (false, None);
        for line in text.lines() {
            let time = line
                .strip_prefix("- ")
                .and_then(|rest| rest.split(' ').next()?.parse::<jiff::Timestamp>().ok());
            if time.is_some() {
                key = (of_own && of_run(line, time), time);
            }
            if !of_own || !known.contains(line) {
                lines.push((key, line));
            }
        }
    }
    lines.sort_by_key(|(key, _)| *key);
    lines
        .iter()
        .fold(String::new(), |text, (_, line)| text + line + "\n")
}

/// `continuation-read --run <run> [--file <f>]` (rules 5 to 7). With no file,
/// and the epic's continuation older than the newest broken session, it reads
/// the one that session started from, or the epic's when that one is gone
/// (#10076).
///
/// # Errors
/// Refuses a protocol-1 run, a continuation that can't be read or fails its
/// check, and any carried path rule 6 refuses, copying nothing.
pub fn read(run_dir: &Path, file: Option<&Path>) -> Verb {
    let run = Run::open(run_dir)?;
    let read = read_of(&run, file)?;
    if larch_core::implement_epic::protocol::drives_session(run.protocol()?) {
        run.write(CONTINUATION_READ, "\n")?;
    }
    Ok(read)
}

/// The run file that says `continuation-read` ended well: until then the
/// session command starts nothing (#9739).
pub(super) const CONTINUATION_READ: &str = "continuation-read";

/// The continuation that `run` is given: `file`, else the one that stands in for an
/// epic's that is older than a broken session, else the epic's. `None` for none. With it
/// what it stands in for.
///
/// # Errors
/// Names a file that can't be read.
pub(super) fn given(
    run: &Run,
    file: Option<&Path>,
) -> Result<(Option<String>, Option<super::recovering::Stale>), String> {
    let stale = match file {
        Some(_) => None,
        None => super::recovering::stale_continuation(run)?,
    };
    let text = match file.or_else(|| stale.as_ref()?.file()) {
        Some(path) => Some(read_file(path)?),
        None if run.exists(EPIC_CONTINUATION) => Some(run.read(EPIC_CONTINUATION)),
        None => None,
    };
    Ok((text, stale))
}

fn read_of(run: &Run, file: Option<&Path>) -> Verb {
    run.protocol()?;
    let (text, stale) = given(run, file)?;
    let Some(text) = text else {
        let mut lines = vec!["continuation none".to_owned()];
        lines.extend(stale.map(|stale| stale.line()));
        return Ok(Outcome::ok(lines));
    };
    let is_epics = file.or_else(|| stale.as_ref()?.file()).is_none();
    let named = check_continuation_for(run, &text, false)?;
    let root = run
        .dir
        .parent()
        .ok_or_else(|| format!("{} has no run root", run.dir.display()))?;
    let real_root =
        fs::canonicalize(root).map_err(|error| format!("{}: {error}", root.display()))?;
    let own = run
        .dir
        .file_name()
        .map(|name| name.to_string_lossy().into_owned());
    let mut dirs: Vec<&str> = Vec::new();
    for path in &named {
        if Some(&path.run_dir) != own.as_ref() && !dirs.contains(&path.run_dir.as_str()) {
            dirs.push(&path.run_dir);
        }
    }
    let mut plan = Plan {
        run,
        copies: Vec::new(),
        newer: false,
        handback: false,
    };
    let mut sources = Vec::new();
    for name in &dirs {
        let under: Vec<&Named> = named.iter().filter(|path| path.run_dir == *name).collect();
        sources.extend(plan.source(root, &real_root, name, &under)?);
    }
    let mut steps: Vec<&str> = Vec::new();
    for path in named
        .iter()
        .filter(|path| Some(&path.run_dir) != own.as_ref())
    {
        if !steps.contains(&path.step.as_str()) {
            steps.push(&path.step);
        }
    }
    // Fails on a receipt of the run's own before anything is written.
    ahead(run, &steps)?;
    run.write(CONTINUED, &text)?;
    let mut lines = vec![format!(
        "continuation {}",
        run.dir.join(CONTINUED).display()
    )];
    // The start of the run compared the epic's own.
    if !is_epics {
        let whose = "the continuation read in place of the epic's";
        lines.extend(super::progress::note_contradiction(run, &text, whose)?);
    }
    lines.extend(stale.map(|stale| stale.line()));
    let rebuilt = plan.copy()?;
    for source in sources {
        if !source.notes.iter().any(|note| note.starts_with("absent ")) {
            lines.push(format!(
                "carried {} {}",
                source.copies,
                source.dir.display()
            ));
        }
        lines.extend(source.notes);
    }
    lines.extend(rebuilt);
    let unrecorded = ahead(run, &steps)?;
    let waits = unrecorded.iter().any(|line| line.starts_with(AHEAD));
    lines.extend(unrecorded);
    if waits && protocol::drives_session(run.protocol()?) {
        lines.push(format!(
            "first session --run {}: it records each hand-back that is `ahead`, which may settle an entry. It may have to ask something before. Then run this again, until no line begins with `ahead`, and act on the entries before you start an owner",
            argument(&run.dir)
        ));
    }
    lines.extend(super::instructions::entry_lines(run, &text)?);
    Ok(Outcome::ok(lines))
}

/// The run file holding the epic's last checkpoint as `start-run` read it:
/// the start of the session that wrote the state block (its writer line).
pub const LAST_CHECKPOINT: &str = "epic-checkpoint";

/// The epic's last checkpoint as the run read it, from `LAST_CHECKPOINT`.
fn last_checkpoint(run: &Run) -> Option<jiff::Timestamp> {
    run.read(LAST_CHECKPOINT).trim().parse().ok()
}

/// The `ahead` and `invalid` lines (rule 7).
fn ahead(run: &Run, steps: &[&str]) -> Result<Vec<String>, String> {
    let mut lines = Vec::new();
    for step in steps {
        let dir = run.dir.join("steps").join(step);
        let recorded = read_optional_file(&dir.join(RECORDED))?;
        lines.extend(ahead_line(run, step, &dir.join("handback.md"), &recorded)?);
    }
    Ok(lines)
}

/// The `ahead` or `invalid` line of the hand-back `file` of `step`: none when
/// `recorded` replays it, or the epic's state is past it.
fn ahead_line(
    run: &Run,
    step: &str,
    file: &Path,
    recorded: &str,
) -> Result<Option<String>, String> {
    let Ok(bytes) = fs::read(file) else {
        return Ok(None);
    };
    let written = stamp(file)?;
    let digest = digest(&bytes);
    if replayed(recorded, &digest, written) {
        return Ok(None);
    }
    // A recording begun and not ended is of no checkpointed state (#9790).
    let begun = file.parent().map_or(Ok(None), super::unfinished::read)?;
    let begun = begun.is_some_and(|kept| kept.digest == digest);
    if !begun && last_checkpoint(run).is_some_and(|time| written < time) {
        return Ok(None);
    }
    outstanding(run, step, file, bytes)
}

/// Whether a step in `state` hides every hand-back of it still to be recorded.
pub const fn is_past(state: StepState) -> bool {
    matches!(
        state,
        StepState::Merged | StepState::Done | StepState::Dropped
    )
}

/// The `ahead` or `invalid` line of the hand-back `bytes` of `file`, which no
/// record is known of: none when the state is past the step.
fn outstanding(
    run: &Run,
    step: &str,
    file: &Path,
    bytes: Vec<u8>,
) -> Result<Option<String>, String> {
    let table = run.table()?;
    let Some(row) = table.get(step) else {
        return Ok(None);
    };
    // A step past it already when its recording began waits for the rest (#9790).
    let begun = file
        .parent()
        .map_or(Ok(false), |dir| stands(run, dir, row))?;
    if is_past(row.state) && !begun {
        return Ok(None);
    }
    let checked = String::from_utf8(bytes)
        .map_err(|_| "not UTF-8 text".to_owned())
        .and_then(|text| {
            if row.kind == StepKind::Skill {
                return Ok(skill_step::parse_for(&text, step, 2)?.verdict());
            }
            let handback = prepare(&table, &parse_owner_v2(&text, step)?)?;
            Ok(handback.owner.verdict.as_str())
        });
    Ok(Some(match checked {
        Ok(verdict) => format!(
            "{AHEAD}{step} {} {verdict} {}",
            row.state.as_str(),
            file.display()
        ),
        Err(why) => format!("invalid {step} {why}"),
    }))
}

fn stamp(path: &Path) -> Result<jiff::Timestamp, String> {
    jiff::Timestamp::try_from(modified(path)?).map_err(|error| error.to_string())
}

/// Whether `name` is a hand-back moved aside: `handback-changed.md`, or the
/// `handback-changed-<k>.md` of a recovery.
fn moved_aside(name: &str) -> bool {
    name.starts_with("handback-changed")
}

/// Whether the run `of` accounted for the hand-back of `digest`, last written
/// at `written`: it recorded it, `kept` saying whether a checkpoint after the
/// record must have kept that, or moved it aside.
///
/// # Errors
/// Names a record that can't be read.
fn accounted(
    of: &Run,
    step: &str,
    digest: &str,
    written: jiff::Timestamp,
    kept: bool,
) -> Result<bool, String> {
    let dir = of.dir.join("steps").join(step);
    let mut recorded = read_optional_file(&dir.join(RECORDED))?;
    if kept {
        recorded = stamp(&of.dir.join("epic.md"))
            .ok()
            .and_then(|time| trim_recorded(&recorded, time))
            .unwrap_or_default();
    }
    // A move and a carry keep the file's time, so an equal one is this very
    // hand-back, not another agent's with the same text.
    Ok(replayed(&recorded, digest, written)
        || file_names(&dir)
            .iter()
            .filter(|name| moved_aside(name))
            .any(|name| is_file_of(&dir.join(name), digest, written))
        || kept && skill_recorded(of, step, digest, written))
}

/// Whether the run `of` recorded the skill hand-back of `digest`, last written
/// at `written`, and then checkpointed, by what a larch before #9777 left,
/// which wrote no `recorded.tsv` line for it: the ledger's last row is its
/// own, and the mark of its record is later than it and earlier than the
/// checkpoint. The mark has whole seconds, so an equal second proves nothing,
/// nor does a mark carried from another run, whose checkpoint this isn't.
fn skill_recorded(of: &Run, step: &str, digest: &str, written: jiff::Timestamp) -> bool {
    let dir = of.dir.join("steps").join(step);
    let read = |name: &str| fs::read_to_string(dir.join(name)).unwrap_or_default();
    let in_order = read(HANDBACK_RECORDED)
        .trim()
        .parse::<jiff::Timestamp>()
        .is_ok_and(|marked| {
            written < marked
                && stamp(&of.dir.join("epic.md"))
                    .is_ok_and(|time| marked.as_second() < time.as_second())
        });
    in_order
        && !read(CARRIED).lines().any(|name| name == HANDBACK_RECORDED)
        && is_file_of(&dir.join("handback.md"), digest, written)
        && skill_step::parse_for(&read("handback.md"), step, 2).is_ok_and(|handback| {
            let row = handback.row(&skill_agent(&dir, step));
            read(HANDBACK_LEDGER).lines().last() == Some(row[1..].join("\t").as_str())
        })
}

/// Whether the hand-back `run` has for `step` was read and needs no second
/// record: it was recorded, moved aside, or refused, or it answers no request
/// that waits.
///
/// # Errors
/// Names a hand-back that can't be read.
pub fn was_read(run: &Run, step: &str) -> Result<bool, String> {
    let dir = run.dir.join("steps").join(step);
    let own = dir.join("handback.md");
    let bytes = fs::read(&own).map_err(|error| format!("{}: {error}", own.display()))?;
    let (digest, written) = (digest(&bytes), stamp(&own)?);
    Ok(is_refused(&dir, &digest, written)
        || accounted(run, step, &digest, written, false)?
        || super::answering::is_spent(run, &dir, &bytes)?)
}

/// Whether the hand-back `run` has for `step` was refused and not recorded
/// since.
///
/// # Errors
/// Names a hand-back that can't be read.
pub(super) fn was_refused(run: &Run, step: &str) -> Result<bool, String> {
    let dir = run.dir.join("steps").join(step);
    let own = dir.join("handback.md");
    let bytes = fs::read(&own).map_err(|error| format!("{}: {error}", own.display()))?;
    let (digest, written) = (digest(&bytes), stamp(&own)?);
    Ok(is_refused(&dir, &digest, written) && !accounted(run, step, &digest, written, false)?)
}

fn is_refused(dir: &Path, digest: &str, written: jiff::Timestamp) -> bool {
    let refused = fs::read_to_string(dir.join(REFUSED)).unwrap_or_default();
    refused == refused_line(digest, written)
}

/// The text of [`REFUSED`] for the hand-back of `digest`, last written at
/// `written`.
fn refused_line(digest: &str, written: jiff::Timestamp) -> String {
    format!("{digest}\t{written}\n")
}

/// Keep that the hand-back `file`, of `digest`, was refused.
///
/// # Errors
/// Names a file that can't be read or written.
pub(super) fn keep_refused(file: &Path, digest: &str) -> Result<(), String> {
    write_atomic(
        &file.with_file_name(REFUSED),
        &refused_line(digest, stamp(file)?),
    )
}

/// Whether a line of `recorded` replays the hand-back of `digest`, last
/// written at `written`.
fn replayed(recorded: &str, digest: &str, written: jiff::Timestamp) -> bool {
    records(recorded)
        .iter()
        .any(|line| line.replays(digest, written))
}

/// Whether `file` has the bytes of `digest` and was last written at `written`.
fn is_file_of(file: &Path, digest: &str, written: jiff::Timestamp) -> bool {
    stamp(file).is_ok_and(|time| time == written)
        && fs::read(file).is_ok_and(|bytes| recording::digest(&bytes) == digest)
}

/// Whether every larch that may have recorded this very hand-back of `step`,
/// of `digest` and last written at `written`, kept what it began (#9790):
/// each run beside `run` that has it is marked so, and one of them, or `run`
/// itself since its start, is where it was written.
pub(super) fn kept_throughout(
    run: &Run,
    step: &str,
    digest: &str,
    written: jiff::Timestamp,
) -> bool {
    let mark = run.path(KEPT_HERE);
    let Ok(started) = stamp(&mark) else {
        return false;
    };
    let root = run.dir.parent().unwrap_or(&run.dir);
    let mut others = file_names(root)
        .into_iter()
        .map(|name| root.join(name))
        .filter(|dir| *dir != run.dir)
        .filter(|dir| {
            is_file_of(
                &dir.join("steps").join(step).join("handback.md"),
                digest,
                written,
            )
        })
        .peekable();
    (written > started || others.peek().is_some())
        && others.all(|dir| dir.join(KEPT_HERE).is_file())
}

/// The `ahead` or `invalid` line of the hand-back a broken session's run `old`
/// left for `step` (#9777), and whether [`carry_step`] has still to bring it
/// into `run`. None once a run accounted for it: `old`, `run`, or one of the
/// runs `between` them. A newer hand-back in `run` accounts for none.
///
/// The epic's last checkpoint accounts for none: it says when a session wrote
/// the state, not that this hand-back is in it.
///
/// # Errors
/// Names a file that can't be read.
pub fn left_handback(
    run: &Run,
    old: &Run,
    between: &[Run],
    step: &str,
) -> Result<Option<(String, bool)>, String> {
    let theirs = old.dir.join("steps").join(step).join("handback.md");
    if !theirs.is_file() {
        return Ok(None);
    }
    let bytes = fs::read(&theirs).map_err(|error| format!("{}: {error}", theirs.display()))?;
    let (digest, written) = (digest(&bytes), stamp(&theirs)?);
    for of in std::iter::once(old).chain(between) {
        if accounted(of, step, &digest, written, true)? {
            return Ok(None);
        }
    }
    if accounted(run, step, &digest, written, false)? {
        return Ok(None);
    }
    let own = run.dir.join("steps").join(step).join("handback.md");
    let to_carry = !is_file_of(&own, &digest, written);
    let file = if to_carry { &theirs } else { &own };
    Ok(outstanding(run, step, file, bytes)?.map(|line| (line, to_carry)))
}

/// Whether the hand-back `run` has for `step` is still to be recorded, as
/// `continuation-read` tells it.
///
/// # Errors
/// Names a file that can't be read.
pub fn own_waits(run: &Run, step: &str) -> Result<bool, String> {
    Ok(!ahead(run, &[step])?.is_empty())
}

/// Whether the step directory `dir` has a file [`carry_step`] may bring with
/// no hand-back.
///
/// # Errors
/// Names a directory that can't be read: it may have some.
pub fn has_files(dir: &Path) -> Result<bool, String> {
    let names = all_file_names(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    Ok(names.iter().any(|name| {
        !never_carried(name)
            && !in_never_carried_dir(name)
            && name != "handback.md"
            && name != HANDBACK_RECORDED
    }))
}

/// Carry the directory of `step` from a broken session's run `old` into `run`,
/// each file newer there than here, a `kept` line for each other one that
/// differs (#10076), and only with `handback` its hand-back,
/// whatever its age: the one of `run` must be accounted for.
///
/// # Errors
/// As [`read`], copying nothing.
pub fn carry_step(run: &Run, old: &Run, step: &str, handback: bool) -> Result<Vec<String>, String> {
    let no_root = || format!("{} has no run root", old.dir.display());
    let root = old.dir.parent().ok_or_else(no_root)?;
    let name = old.dir.file_name().ok_or_else(no_root)?.to_string_lossy();
    let real_root =
        fs::canonicalize(root).map_err(|error| format!("{}: {error}", root.display()))?;
    let named = Named {
        run_dir: name.to_string(),
        step: step.to_owned(),
        path: String::new(),
    };
    let mut plan = Plan {
        run,
        copies: Vec::new(),
        newer: true,
        handback,
    };
    let source = plan.source(root, &real_root, &name, &[&named])?;
    let mut lines = plan.copy()?;
    if let Some(source) = source {
        lines.insert(
            0,
            format!("carried {} {}", source.copies, source.dir.display()),
        );
        lines.extend(source.notes);
    }
    Ok(lines)
}
