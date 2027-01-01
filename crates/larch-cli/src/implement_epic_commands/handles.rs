//! `--handle`: one short name for a call's `--run` and `--step` (#10050).
//!
//! `brief` gives an owner and a fixer theirs, `start-run` a session its own.
//! A handle, `<step>.own.<n>.<8 hex>`, `<step>.fix-<round>.<n>.<8 hex>` or
//! `-.session.<n>.<8 hex>`, names a record in `handles/` in the machine's
//! lock directory. The record holds the run, its session and loop, the step,
//! role, attempt and installation the handle stands for, and the hex digits
//! are its digest.
//! [`expand`] checks the record and puts the arguments in the handle's place
//! before the command line is parsed, so a verb does what it does with the
//! explicit arguments. The run is only ever the record's: neither the working
//! directory, the newest run nor a variable names it.

use super::{
    ImplementEpicCommand, Run, all_file_names,
    allowance::issued_runs,
    bindings, call_forms,
    cleaning::CLONES,
    file_names, fixing,
    ledger::{
        LEDGER, RUN_TSV, ledger, pairs_of, read_pairs, render_pairs, run_root_dirs, session_of,
        started_in,
    },
    locks::{lock_dir, older_locks},
    read_file, real_dir,
    round_files::CARRIED,
    session_requests::{dir_of, last_request},
    steps, write_atomic,
};
use clap::Subcommand as _;
use larch_core::{
    hex_lower,
    implement_epic::{
        brief,
        grand_driver::cycle_of,
        installation::INSTALLATION_FILE,
        is_token,
        ledger::{BROKEN, LedgerRow},
        read_optional, read_optional_file,
    },
    shell_quote,
};
use sha2::{Digest as _, Sha256};
use std::{
    cell::RefCell,
    ffi::OsString,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

/// The flag, given once and before any `--`.
pub(super) const FLAG: &str = "--handle";
/// The step of a session's handle.
const NO_STEP: &str = "-";
/// The loop of a run that has none.
pub(super) const NO_LOOP: &str = "-";
/// The role's word of a driver's handle.
const DRIVER: &str = "driver";
/// The one verb of a driver.
const TURN: &str = "grand-turn";

/// Whose calls a handle is for, with the number of the agent's attempt.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Holder {
    Session(u32),
    Owner(u32),
    Fixer {
        round: u32,
        attempt: u32,
    },
    /// The driver of the epic's review, whose step is its key.
    Driver(u32),
}

impl Holder {
    /// The role's word and the attempt's number, as a handle spells them.
    fn words(self) -> (String, u32) {
        match self {
            Self::Session(number) => ("session".to_owned(), number),
            Self::Owner(number) => ("own".to_owned(), number),
            Self::Fixer { round, attempt } => (format!("fix-{round}"), attempt),
            Self::Driver(number) => (DRIVER.to_owned(), number),
        }
    }

    fn parse(role: &str, attempt: &str) -> Option<Self> {
        let attempt = attempt.parse().ok()?;
        match role {
            "session" => Some(Self::Session(attempt)),
            "own" => Some(Self::Owner(attempt)),
            DRIVER => Some(Self::Driver(attempt)),
            _ => Some(Self::Fixer {
                round: role.strip_prefix("fix-")?.parse().ok()?,
                attempt,
            }),
        }
    }
}

/// What a handle stands for.
struct Record {
    run: PathBuf,
    /// [`NO_STEP`] for a session's.
    step: String,
    holder: Holder,
    /// The number of the run's session.
    session: u32,
    /// That session's id: numbers restart in each loop.
    id: String,
    /// The run's loop directory, as its `run.tsv` names it, or [`NO_LOOP`].
    looped: String,
    /// The plugin root of the installation that made it.
    root: String,
    /// The digest of the run's installation record then, `-` for none.
    installation: String,
}

impl Record {
    fn text(&self) -> String {
        let (role, attempt) = self.holder.words();
        render_pairs(&[
            ("run", self.run.display().to_string()),
            ("step", self.step.clone()),
            ("role", role),
            ("attempt", attempt.to_string()),
            ("session", self.session.to_string()),
            ("id", self.id.clone()),
            ("loop", self.looped.clone()),
            ("root", self.root.clone()),
            ("installation", self.installation.clone()),
        ])
    }

    fn name(&self) -> String {
        let (role, attempt) = self.holder.words();
        let digest = hex_lower(&Sha256::digest(self.text()));
        format!("{}.{role}.{attempt}.{}", self.step, &digest[..8])
    }

    /// The record in the file at `path`; `None` when it is out of form.
    fn read(path: &Path) -> Option<Self> {
        let pairs = read_pairs(path);
        let value = |key: &str| pairs.get(key).filter(|value| !value.is_empty()).cloned();
        Some(Self {
            run: value("run")?.into(),
            step: value("step")?,
            holder: Holder::parse(&value("role")?, &value("attempt")?)?,
            session: value("session")?.parse().ok()?,
            id: value("id")?,
            looped: value("loop")?,
            root: value("root")?,
            installation: value("installation")?,
        })
    }

    /// Why the handle no longer stands for work under way: another
    /// installation than its own runs, or its agent's attempt has ended.
    fn check(&self) -> Result<(), String> {
        let root = plugin_root()?;
        if root != self.root {
            return Err(format!(
                "it is of the installation at {}, and the one at {root} runs: call its own \
                 scripts/larch.sh",
                self.root
            ));
        }
        let run = Run::open(&self.run)?;
        if installation_of(&run)? != self.installation {
            return Err("its run keeps another installation now".to_owned());
        }
        self.goes_on(&run)?;
        match self.holder {
            Holder::Session(_) => Ok(()),
            Holder::Owner(number) => {
                let dir = self.step_dir(&run)?;
                let newest = newest_owner(&dir);
                if newest != Some(number) {
                    Err(format!(
                        "owner {number} of step {} has ended: owner {} came after it",
                        self.step,
                        newest.unwrap_or_default()
                    ))
                } else if dir.join(steps::HANDBACK_RECORDED).exists() {
                    Err(format!(
                        "owner {number} of step {} has ended: its hand-back is recorded",
                        self.step
                    ))
                } else {
                    Ok(())
                }
            }
            Holder::Fixer { round, attempt } => {
                fixing::outstanding(&self.step_dir(&run)?, round, attempt)
            }
            Holder::Driver(number) => {
                let last = last_request(&dir_of(&run, &self.step))?;
                let newest = last.map_or(0, |last| last.attempt);
                if newest == number {
                    Ok(())
                } else {
                    Err(format!(
                        "driver {number} has ended: driver {newest} came after it"
                    ))
                }
            }
        }
    }

    /// Refuse a session that is over for the handle's holder.
    fn goes_on(&self, run: &Run) -> Result<(), String> {
        let looped = self.loop_now(run)?;
        let over = looped.map_or(Ok(false), |looped| self.session_over(&looped))?;
        if over {
            return Err(format!("session {} has ended", self.session));
        }
        Ok(())
    }

    /// The loop of the handle's session as the run's own records and the
    /// loop's ledger give it now, `None` for a run that never had one.
    ///
    /// # Errors
    /// Names the one that is missing, unreadable or no longer as the handle's
    /// record has it: nothing then shows that the session is under way.
    fn loop_now(&self, run: &Run) -> Result<Option<Loop>, String> {
        let (number, id) = own_session(run)?;
        if (number, &id) != (self.session, &self.id) {
            return Err(format!(
                "{} names session {number} {id}, not {} {}",
                run.path("session").display(),
                self.session,
                self.id
            ));
        }
        let file = run.path(RUN_TSV);
        let differs = |why: &str| Err(format!("{}: {why}", file.display()));
        let Some(text) = read_optional(&file)? else {
            return if self.looped == NO_LOOP {
                Ok(None)
            } else {
                differs("it is missing")
            };
        };
        let pairs = pairs_of(&text);
        let is = |key: &str, value: &str| pairs.get(key).is_some_and(|given| given == value);
        if !is("loop", &self.looped)
            || !is("session", &self.session.to_string())
            || !is("id", &self.id)
        {
            return differs(&format!(
                "it does not name session {} {} of the loop {}",
                self.session, self.id, self.looped
            ));
        }
        let Some(epic) = pairs.get("epic").filter(|epic| !epic.is_empty()) else {
            return differs("it names no epic");
        };
        let dir = PathBuf::from(&self.looped);
        let mut rows = ledger(&dir)?;
        let Some(at) = rows
            .iter()
            .position(|row| row.session == self.session && row.id == self.id)
        else {
            return Err(format!(
                "{} has no session {} {}",
                dir.join(LEDGER).display(),
                self.session,
                self.id
            ));
        };
        let later = rows.split_off(at + 1);
        Ok(Some(Loop {
            dir,
            epic: epic.clone(),
            verdict: rows.remove(at).verdict,
            later,
        }))
    }

    /// Whether the handle's session is over for its holder. A session's own is
    /// once it has an end or another came after it. An owner or a fixer of one
    /// that broke off may still be at work, and `recover` waits for it, until
    /// a later session briefs the step.
    fn session_over(&self, looped: &Loop) -> Result<bool, String> {
        let ended = looped.verdict != "-";
        if matches!(self.holder, Holder::Session(_) | Holder::Driver(_)) {
            return Ok(ended || !looped.later.is_empty());
        }
        Ok((ended && looped.verdict != BROKEN) || looped.briefed_later(&self.step)?)
    }

    fn step_dir(&self, run: &Run) -> Result<PathBuf, String> {
        super::named_step(&run.table()?, &self.step)?;
        run.step_dir(&self.step)
    }
}

/// The running installation's plugin root.
fn plugin_root() -> Result<String, String> {
    let root = bindings::env("CLAUDE_PLUGIN_ROOT")
        .ok_or_else(|| "CLAUDE_PLUGIN_ROOT is unset".to_owned())?;
    Ok(real_dir(Path::new(&root))?.display().to_string())
}

/// The digest of the installation record `run` keeps, `-` for none.
fn installation_of(run: &Run) -> Result<String, String> {
    let path = run.dir.join(INSTALLATION_FILE);
    match fs::read(&path) {
        Ok(bytes) => Ok(hex_lower(&Sha256::digest(bytes))),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok("-".to_owned()),
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

pub(super) fn newest_owner(dir: &Path) -> Option<u32> {
    let names = file_names(dir);
    names
        .iter()
        .filter_map(|name| brief::owner_brief_number(name))
        .max()
}

/// The loop of a handle's session.
struct Loop {
    dir: PathBuf,
    epic: String,
    /// The session's verdict, `-` until it has one.
    verdict: String,
    /// The sessions launched after it.
    later: Vec<LedgerRow>,
}

impl Loop {
    /// Whether a later session briefed an owner of `step`.
    ///
    /// # Errors
    /// Names a later run that is gone, and what of a run with such a brief is
    /// missing, unreadable or contradicts another, so that it may be a later
    /// session's.
    fn briefed_later(&self, step: &str) -> Result<bool, String> {
        if self.later.is_empty() {
            return Ok(false);
        }
        for row in &self.later {
            let runs = issued_runs(&self.dir, row.session)?;
            if let Some(gone) = runs.iter().find(|run| !run.is_dir()) {
                return Err(format!(
                    "session {}'s run {} is gone",
                    row.session,
                    gone.display()
                ));
            }
        }
        for run in run_root_dirs(&self.dir)? {
            if !briefed_in(&run, step)? || of_another_epic(&run, &self.epic)? {
                continue;
            }
            for row in &self.later {
                if started_in(&run, &self.epic, row.session, &row.id)?.is_some() {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }
}

/// Whether the run `run` wrote an owner's brief of `step`: one that is not
/// carried there from an earlier run.
///
/// # Errors
/// Names what of it can't be read.
fn briefed_in(run: &Path, step: &str) -> Result<bool, String> {
    let dir = run.join("steps").join(step);
    let names = match all_file_names(&dir) {
        Ok(names) => names,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(format!("{}: {error}", dir.display())),
    };
    let carried = read_optional_file(&dir.join(CARRIED))?;
    Ok(names.iter().any(|name| {
        brief::owner_brief_number(name).is_some() && !carried.lines().any(|line| line == name)
    }))
}

/// Whether the run `run` names an epic, and only others than `epic`.
///
/// # Errors
/// Names a record of it that can't be read.
fn of_another_epic(run: &Path, epic: &str) -> Result<bool, String> {
    let own = read_optional(&run.join("epic"))?.map(|text| text.trim().to_owned());
    let named = read_optional(&run.join(RUN_TSV))?.and_then(|text| pairs_of(&text).remove("epic"));
    let mut epics = own.into_iter().chain(named).peekable();
    Ok(epics.peek().is_some() && epics.all(|other| !other.is_empty() && other != epic))
}

/// The number and the id in the `session` file of `run`.
///
/// # Errors
/// Names the file when it is missing, can't be read or is damaged.
fn own_session(run: &Run) -> Result<(u32, String), String> {
    let file = run.path("session");
    session_of(&read_file(&file)?)
        .map(|(number, id)| (number, id.to_owned()))
        .ok_or_else(|| format!("{} is damaged", file.display()))
}

/// The loop directory `run` names, [`NO_LOOP`] for a run that has none.
///
/// # Errors
/// Names a `run.tsv` that names no loop, or that a run of a loop lost: such a
/// run also keeps its loop's installation.
pub(super) fn loop_of(run: &Run) -> Result<String, String> {
    let file = run.path(RUN_TSV);
    let Some(text) = read_optional(&file)? else {
        return if run.exists(INSTALLATION_FILE) {
            Err(format!("{}: it is missing", file.display()))
        } else {
            Ok(NO_LOOP.to_owned())
        };
    };
    pairs_of(&text)
        .remove("loop")
        .filter(|dir| !dir.is_empty())
        .ok_or_else(|| format!("{} names no loop", file.display()))
}

/// Where the records are, made by neither the caller nor the run: beside the
/// machine-wide locks.
fn records() -> Result<PathBuf, String> {
    Ok(lock_dir(&Run::settings()?)?.join("handles"))
}

/// What the handle of `holder` in `run` stands for, for `step` unless it is a
/// session's.
fn record_of(run: &Run, step: Option<&str>, holder: Holder) -> Result<Record, String> {
    let root = plugin_root()?;
    let (session, id) = own_session(run)?;
    Ok(Record {
        run: run.dir.clone(),
        step: step.unwrap_or(NO_STEP).to_owned(),
        holder,
        session,
        id,
        looped: loop_of(run)?,
        installation: installation_of(run)?,
        root,
    })
}

/// Refuse the session of `run` once it is over, as its handle would.
///
/// # Errors
/// Names the session that has ended, and a record that doesn't show it under way.
pub(super) fn session_goes_on(run: &Run) -> Result<(), String> {
    let (number, _) = own_session(run)?;
    record_of(run, None, Holder::Session(number))?.goes_on(run)
}

/// Make the handle of `holder` in `run`, for `step` unless it is a session's.
/// Made again, it is the same one.
///
/// # Errors
/// Names a record of the run that can't be read, and one that could not be
/// written.
pub(super) fn make(run: &Run, step: Option<&str>, holder: Holder) -> Result<String, String> {
    let record = record_of(run, step, holder)?;
    let dir = records()?;
    fs::create_dir_all(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    let name = record.name();
    write_atomic(&dir.join(&name), &record.text())?;
    Ok(name)
}

/// Whether `name` has a handle's form. It is read from its end, since a
/// step's name may have dots.
fn in_form(name: &str) -> bool {
    let mut parts = name.rsplitn(4, '.');
    let mut next = || parts.next().unwrap_or_default();
    let (digest, attempt, role, step) = (next(), next(), next(), next());
    digest.len() == 8
        && digest.bytes().all(|byte| byte.is_ascii_hexdigit())
        && Holder::parse(role, attempt).is_some()
        && (step == NO_STEP || is_token(step) || cycle_of(step).is_some())
}

fn refused(name: &str, why: &str) -> String {
    format!("handle `{name}`: {why}; nothing was changed")
}

fn find(name: &str) -> Result<Record, String> {
    let refused = |why: &str| refused(name, why);
    if !in_form(name) {
        // It can be any text.
        return Err("--handle: it has not the form of one; nothing was changed".to_owned());
    }
    let made = records()?.join(name);
    // One an older larch made says which installation to call.
    let older = older_locks(&Run::settings()?).map(|dir| dir.join("handles").join(name));
    let path = [Some(made), older]
        .into_iter()
        .flatten()
        .find(|path| path.is_file())
        .ok_or_else(|| refused("unknown: no agent on this machine was given it"))?;
    let record = Record::read(&path)
        .filter(|record| record.name() == name)
        .ok_or_else(|| refused("its record is damaged"))?;
    record.check().map_err(|why| refused(&why))?;
    Ok(record)
}

/// The handle a call was given, and what it stands for.
#[derive(Clone)]
struct Given {
    name: String,
    run: String,
    step: String,
}

thread_local! {
    static BY_HANDLE: RefCell<Option<Given>> = const { RefCell::new(None) };
}

/// Verbs whose `--dir` is a step's directory.
const STEP_DIR_VERBS: [&str; 3] = ["settle", "decide", "checks"];

/// The arguments `record` stands for in a call of `verb`, whose own
/// arguments are those of `command`.
fn stands_for(
    record: &Record,
    verb: &str,
    command: &clap::Command,
    words: &[String],
) -> Result<Vec<OsString>, String> {
    let has = |name: &str| {
        command
            .get_arguments()
            .any(|argument| argument.get_long() == Some(name))
    };
    let gives = |name: &str| {
        words
            .iter()
            .any(|text| text == name || text.starts_with(&format!("{name}=")))
    };
    let of_driver = matches!(record.holder, Holder::Driver(_));
    if of_driver != (verb == TURN) {
        return Err(if of_driver {
            format!("the driver of the epic's review runs `{TURN}` alone")
        } else {
            format!("`{TURN}` is for the driver of the epic's review")
        });
    }
    let step = (record.step != NO_STEP).then_some(record.step.as_str());
    // Neither an owner nor a fixer runs these, and a step given by its place
    // could be another's.
    let by_place = || {
        command
            .get_positionals()
            .any(|argument| argument.get_id() == "step")
    };
    if step.is_some() && (brief::STATE_VERBS.contains(&verb) || by_place()) {
        return Err(format!("{verb} is the session's to run, by its own handle"));
    }
    let step_dir = |step: &str| record.run.join("steps").join(step);
    // Of `check-worker`'s kinds, `compiled` alone reads a step's directory.
    let compiled = verb == "check-worker"
        && (words.iter().any(|text| text == "--kind=compiled")
            || words
                .windows(2)
                .any(|pair| pair[0] == "--kind" && pair[1] == "compiled"));
    let by_dir = compiled || (!has("run") && has("dir") && STEP_DIR_VERBS.contains(&verb));
    let mut stands: Vec<(&str, OsString)> = Vec::new();
    if by_dir {
        let step = step.ok_or("a session's handle names no step: give --dir")?;
        stands.push(("--dir", step_dir(step).into()));
    } else if has("run") {
        stands.push(("--run", record.run.clone().into()));
        if let Some(step) = step.filter(|_| has("step")) {
            stands.push(("--step", step.into()));
        }
        if let Holder::Driver(number) = record.holder {
            stands.push(("--attempt", number.to_string().into()));
        }
    } else {
        return Err(format!("{verb} takes no {FLAG}"));
    }
    if let Some((name, _)) = stands.iter().find(|(name, _)| gives(name)) {
        return Err(format!("{FLAG} stands for {name}: give one of them"));
    }
    Ok(stands
        .into_iter()
        .flat_map(|(name, value)| [name.into(), value])
        .collect())
}

/// A command line of `implement-epic`, `argv` from its verb on, with the
/// arguments its handle stands for in the handle's place, and each argument
/// `steps/…` under the handle's run. One without a handle is left as it is.
///
/// # Errors
/// Refuses a handle that is unknown, damaged, of an ended attempt or session
/// or of another installation, two handles, a handle beside an argument it
/// stands for, one given to a verb of no run, and a step's given to a verb
/// that writes the state tables.
pub fn expand(argv: Vec<OsString>) -> Result<Vec<OsString>, String> {
    BY_HANDLE.set(None);
    call_forms::keep(&argv);
    let given: Vec<String> = argv
        .iter()
        .take_while(|text| *text != "--")
        .map(|text| text.to_string_lossy().into_owned())
        .collect();
    let inline = format!("{FLAG}=");
    let mut places = given
        .iter()
        .enumerate()
        .filter(|(_, text)| *text == FLAG || text.starts_with(&inline));
    let Some((at, text)) = places.next() else {
        return Ok(argv);
    };
    if places.next().is_some() {
        return Err(format!("{FLAG} is given twice"));
    }
    let (name, width) = match text.strip_prefix(&inline) {
        Some(name) => (name, 1),
        None => (
            given
                .get(at + 1)
                .ok_or_else(|| format!("{FLAG} names no handle"))?
                .as_str(),
            2,
        ),
    };
    let mut command =
        ImplementEpicCommand::augment_subcommands(clap::Command::new("implement-epic"));
    for word in &given {
        let Some(next) = command.find_subcommand(word).cloned() else {
            break;
        };
        command = next;
    }
    let record = find(name)?;
    let stands =
        stands_for(&record, &given[0], &command, &given).map_err(|why| refused(name, &why))?;
    // A text of several words, as `log --text`, is no path.
    let in_run = |text: OsString| match text.to_str() {
        Some(path) if path.starts_with("steps/") && !path.contains(char::is_whitespace) => {
            record.run.join(path).into()
        }
        _ => text,
    };
    let mut words = argv.into_iter();
    let mut line: Vec<OsString> = words.by_ref().take(at).map(in_run).collect();
    line.extend(stands);
    line.extend(words.skip(width).map(in_run));
    BY_HANDLE.set(Some(Given {
        name: name.to_owned(),
        run: record.run.display().to_string(),
        step: record.step,
    }));
    call_forms::keep(&line);
    Ok(line)
}

/// Whether the handle of the call under way names a step; `None` for a call
/// without one.
pub(super) fn given_step() -> Option<bool> {
    BY_HANDLE.with_borrow(|given| given.as_ref().map(|given| given.step != NO_STEP))
}

/// `line` with each `long`, a whole run of arguments, as `short`.
fn put_short(line: &str, long: &str, short: &str) -> String {
    let mut out = String::new();
    let mut rest = line;
    while let Some((before, after)) = rest.split_once(long) {
        out.push_str(before);
        let whole = !after.starts_with(|next: char| {
            next.is_alphanumeric() || matches!(next, '-' | '_' | '.' | '/')
        });
        out.push_str(if whole { short } else { long });
        rest = after;
    }
    out + rest
}

/// A line a call by handle prints: a command it names takes the same handle,
/// and a path under its run's `steps/`, which such a call takes back, is
/// relative to the run. Each path that the caller opens itself stays
/// absolute: the run's own files, a clone and a job's files. So does a
/// `--dir`, and a line with an agent's prompt or a command that runs without
/// the handle is left as it is.
pub(super) fn shown(line: &str) -> String {
    let Some(given) = BY_HANDLE.with_borrow(Clone::clone) else {
        return line.to_owned();
    };
    if line.starts_with("prompt ") || line.contains("larch.sh") || line.contains("bgjob start") {
        return line.to_owned();
    }
    let Given { name, run, step } = given;
    let short = format!("{FLAG} {name}");
    let whole = shell_quote(&run);
    let line = if step == NO_STEP {
        put_short(line, &format!("--run {whole}"), &short)
    } else {
        let by_step = put_short(line, &format!("--run {whole} --step {step}"), &short);
        let dir = shell_quote(&format!("{run}/steps/{step}"));
        put_short(&by_step, &format!("--dir {dir}"), &short)
    };
    let base = format!("{run}/");
    let mut out = String::new();
    let mut rest = line.as_str();
    while let Some((before, after)) = rest.split_once(&base) {
        out.push_str(before);
        let mut parts = after.split('/');
        // [`expand`] takes no path with a space in it. Only a quoted one has any.
        let has_space = before.ends_with('\'') && {
            // How `shell_quote` writes a quote within the quotes.
            let after = after.replace(r#"'"'"'"#, "");
            let (path, _) = after.split_once('\'').unwrap_or((&after, ""));
            path.contains(char::is_whitespace)
        };
        let taken_back = parts.next() == Some("steps")
            && !matches!(parts.nth(1), Some(CLONES | "bgjob"))
            && !has_space;
        if !taken_back
            || before.ends_with("--dir ")
            || before.ends_with("--dir '")
            || before.ends_with(|last: char| last.is_alphanumeric() || last == '/')
        {
            out.push_str(&base);
        }
        rest = after;
    }
    out + rest
}

/// The words of a brief's example as [`expand`] would put them, its handle a
/// session's when `step` is false: what checks the example against its verb.
#[cfg(test)]
pub(super) fn example(verb: &str, words: &[String], step: bool) -> Result<Vec<String>, String> {
    let Some(at) = words.iter().position(|word| word == FLAG) else {
        return Ok(words.to_vec());
    };
    let mut command =
        ImplementEpicCommand::augment_subcommands(clap::Command::new("implement-epic"));
    for word in std::iter::once(verb).chain(words.iter().map(String::as_str)) {
        let Some(next) = command.find_subcommand(word).cloned() else {
            break;
        };
        command = next;
    }
    let record = Record {
        run: "r".into(),
        step: if step { "s" } else { NO_STEP }.to_owned(),
        holder: Holder::Session(1),
        session: 1,
        id: "-".to_owned(),
        looped: NO_LOOP.to_owned(),
        root: "-".to_owned(),
        installation: "-".to_owned(),
    };
    let mut line = words[..at].to_vec();
    line.extend(
        stands_for(&record, verb, &command, words)?
            .into_iter()
            .map(|word| word.to_string_lossy().into_owned()),
    );
    line.extend_from_slice(&words[at + 2..]);
    Ok(line)
}
