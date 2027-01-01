//! Bugs of larch that a run under `/run-and-debug` meets (#9915).
//!
//! `loop-start` notes each session it starts for a debugger. The run's
//! agents then log each bug of larch with `anomaly`, the reviewer CLIs in a
//! line beside their answer, and `watch` and `inbox` hand the session a
//! notice of each to pass on. An entry stays open until it names its issue,
//! and the hand-back repeats the open and the unsent ones. What a session
//! that broke off left goes to the next one.
//! Where a command drives the session, it hands each notice over by itself
//! (#10663).
//! A run with no debugger never comes here.

use super::{
    AnomalyArgs, Outcome, Run, Verb, argument,
    binding::Pace,
    bindings,
    granting::read_ledger,
    ledger::{RUN_TSV, ledger, read_pairs, refuse_unread, run_root_dirs},
    operator_answers::{LedgerLock, hold_ledger},
    steps, write_atomic,
};
use larch_core::env::CLAUDE_PLUGIN_ROOT;
use larch_core::implement_epic::{
    found::anomaly_entry,
    ledger::BROKEN,
    looping::NOTICE_LINES,
    protocol,
    records::{Anomaly, parse_anomalies},
    reread::forget,
    start_texts::DEBUGGED_RULES,
    table::{is_issue_ref, one_line},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

/// The file of the loop directory that holds the id of each session started
/// for a debugger, one a line.
const DEBUGGED: &str = "debugged";
/// The published entries `A<n>`, and the private ones `P<n>`, which no
/// checkpoint reads.
const PUBLIC: &str = "anomalies.md";
const PRIVATE: &str = "private-anomalies.md";
/// How far each notice of the run came, a line each: its [`mark`], one of
/// the three words below, and the id of the session that did it.
const NOTICES: &str = "notices.tsv";
/// `inbox` printed it, so `watch` ends on it no more.
const SHOWN: &str = "shown";
/// It was sent.
const PASSED: &str = "passed";
/// `anomaly --open` gave it for the session's hand-back.
const LISTED: &str = "listed";
/// What an open entry is filed as.
const OPEN: &str = "- for the debugger";
/// The start of a reviewer's line about a bug of larch, and of one whose
/// text stays on this machine.
const REVIEWER_LINE: &str = "larch-bug: ";
const PRIVATE_LINE: &str = "larch-bug-private: ";

/// Whether the lifecycle context `parent` is `/run-and-debug`'s.
///
/// # Errors
/// Refuses a context that can't be read.
pub fn from_debugger(parent: Option<&Path>) -> Result<bool, String> {
    parent.map_or(Ok(false), |file| {
        larch_adapters::run_lifecycle::context_skill(file)
            .map(|skill| skill == "run-and-debug")
            .map_err(|error| format!("--parent-context {}: {error}", file.display()))
    })
}

/// Note session `id` of the loop in `dir` as a debugger's, beside the
/// earlier ones.
///
/// # Errors
/// Fails on a note that can't be read or written.
pub fn note_session(dir: &Path, id: &str) -> Result<(), String> {
    let path = dir.join(DEBUGGED);
    write_atomic(&path, &format!("{}{id}\n", read_ledger(&path)?))
}

/// The loop directory of `run`, if it has one, and its debugged sessions' ids.
fn noted(run: &Run) -> Result<Option<(PathBuf, BTreeSet<String>)>, String> {
    let pairs = run.read_kept(RUN_TSV)?;
    let Some(dir) = pairs.lines().find_map(|line| line.strip_prefix("loop\t")) else {
        return Ok(None);
    };
    let dir = PathBuf::from(dir);
    let ids = read_ledger(&dir.join(DEBUGGED))?;
    Ok(Some((dir, ids.lines().map(str::to_owned).collect())))
}

/// Whether a debugger started this run's session, a later one started or not.
///
/// # Errors
/// Fails on a note that is there but can't be read.
pub fn debugged(run: &Run) -> Result<bool, String> {
    Ok(noted(run)?.is_some_and(|(_, ids)| ids.contains(&run.session().1)))
}

/// `start-run`'s lines past the run's own: what an earlier session left, and
/// `debugged` when a debugger started this one. Where a command drives the
/// session, whose text knows of no debugger, the line names the rules.
///
/// # Errors
/// As [`debugged`], and without the plugin's root.
pub fn start_lines(run: &Run) -> Result<Vec<String>, String> {
    let mut lines = super::recovering::start_lines(run);
    if !debugged(run)? {
        return Ok(lines);
    }
    if !protocol::drives_session(run.protocol()?) {
        lines.push("debugged".to_owned());
        return Ok(lines);
    }
    let root = bindings::env(CLAUDE_PLUGIN_ROOT)
        .ok_or_else(|| format!("{CLAUDE_PLUGIN_ROOT} is unset"))?;
    lines.push(format!(
        "debugged: read {root}/{DEBUGGED_RULES} whole before anything else"
    ));
    Ok(lines)
}

/// The part of a brief that tells an agent of a debugged run how to report,
/// after that of an urgent run and the operator's words that the epic lacks, or nothing. `step` is a step or a work's key; `panel` is whether a
/// reviewer CLI reads the brief.
///
/// # Errors
/// Names a reference that can't be read.
pub fn brief_part(
    run: &Run,
    (step, panel, by): (&str, bool, &str),
    root: Option<&str>,
) -> Result<String, String> {
    let root = root.unwrap_or_default();
    let urgent = super::urgent::brief_part(run, panel);
    let urgent = format!("{urgent}{}", super::declined::brief_part(run, panel)?);
    if !debugged(run)? {
        return Ok(urgent);
    }
    let name = if panel {
        "bug-report-cli.md"
    } else {
        "bug-report.md"
    };
    let path = Path::new(root)
        .join("skills/implement-epic/references/v2")
        .join(name);
    let text = fs::read_to_string(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(format!(
        "{urgent}\n{}",
        larch_core::implement_epic::brief::fill_root(&text, root)?
            .replace("{{run}}", &argument(&run.dir))
            .replace("{{step}}", step)
            .replace("{{by}}", by)
    ))
}

/// The run's ledger lock, under which its anomalies change. It is taken on a
/// thread of its own, since a caller may be on a runtime already.
///
/// # Errors
/// As [`hold_ledger`].
pub fn hold_run(run: &Run) -> Result<LedgerLock, String> {
    std::thread::scope(|scope| {
        scope
            .spawn(|| hold_ledger(&Pace::real(), &run.dir))
            .join()
            .map_err(|_| "the run's ledger lock can't be taken".to_owned())?
    })
    // The thread that took it forgot only its own.
    .inspect(|_| forget())
}

fn file_of(entry: &str) -> &'static str {
    if entry.starts_with('P') {
        PRIVATE
    } else {
        PUBLIC
    }
}

/// The entries of `file`, a private one named `P<n>`.
fn named(run: &Run, file: &str) -> Result<Vec<Anomaly>, String> {
    let mut found = parse_anomalies(&run.read_kept(file)?).0;
    if file == PRIVATE {
        for entry in &mut found {
            entry.entry = entry.entry.replacen('A', "P", 1);
        }
    }
    Ok(found)
}

/// Write `file` anew from the entries [`named`] gave.
fn rewrite(run: &Run, file: &str, entries: &[Anomaly]) -> Result<(), String> {
    let text: Vec<String> = entries
        .iter()
        .map(|entry| {
            let number = entry.entry[1..].parse().unwrap_or(0);
            anomaly_entry(
                number,
                &entry.what,
                &entry.place,
                &entry.instead,
                &entry.filed,
            )
        })
        .collect();
    run.write(file, &text.join("\n"))
}

/// A run whose entries this session's debugger is told of: its own, or one
/// of an earlier debugged session of the loop.
struct Home {
    run: Run,
    /// The session's number, `<n>-<k>` for its `k`th run past the first, the
    /// same in every session that names it.
    session: String,
    own: bool,
}

impl Home {
    /// The name of its `entry` in this session: `A<n>`, or
    /// `<session>.A<n>` of an earlier one.
    fn name(&self, entry: &str) -> String {
        if self.own {
            entry.to_owned()
        } else {
            format!("{}.{entry}", self.session)
        }
    }

    /// The entry that `name` means, if it is one of these: [`Self::name`], or
    /// `<session>.<entry>`, which means the same in every session.
    fn entry(&self, name: &str) -> Result<Option<String>, String> {
        let entry = name.rsplit('.').next().unwrap_or(name);
        let known = (self.name(entry) == name || format!("{}.{entry}", self.session) == name)
            && named(&self.run, file_of(entry))?
                .iter()
                .any(|known| known.entry == entry);
        Ok(known.then(|| entry.to_owned()))
    }
}

/// Every home of a debugged run, its own last, and the ids of the sessions
/// that handed back in form; none of a run with no debugger.
///
/// # Errors
/// Names a record, or a run that may be one of them, that can't be read: its
/// reports are unknown, not absent (#10081).
fn homes(run: &Run) -> Result<(Vec<Home>, BTreeSet<String>), String> {
    let (n, own) = run.session();
    let Some((dir, ids)) = noted(run)?.filter(|(_, ids)| ids.contains(&own)) else {
        return Ok((Vec::new(), BTreeSet::new()));
    };
    let rows = ledger(&dir)?;
    let ended = rows
        .iter()
        .filter(|row| row.verdict != "-" && row.verdict != BROKEN)
        .map(|row| row.id.clone())
        .collect();
    let mut runs: BTreeMap<String, Vec<(String, PathBuf)>> = BTreeMap::new();
    for path in run_root_dirs(&dir)? {
        refuse_unread(&path, ids.iter().map(String::as_str))?;
        let mut pairs = read_pairs(&path.join(RUN_TSV));
        if let Some(id) = pairs.remove("id").filter(|id| ids.contains(id))
            && pairs.get("epic") == Some(&run.epic())
        {
            let started = pairs.remove("started").unwrap_or_default();
            runs.entry(id).or_default().push((started, path));
        }
    }
    let mut homes = Vec::new();
    let mut label = n.to_string();
    let last = rows.iter().position(|row| row.id == own);
    for row in rows.iter().take(last.map_or(rows.len(), |at| at + 1)) {
        let mut of = runs.remove(&row.id).unwrap_or_default();
        of.sort();
        for (k, (_, path)) in of.into_iter().enumerate() {
            let home = Run::open(&path)?;
            let session = if k == 0 {
                row.session.to_string()
            } else {
                format!("{}-{}", row.session, k + 1)
            };
            if home.dir == run.dir {
                label = session;
                continue;
            }
            homes.push(Home {
                run: home,
                session,
                own: false,
            });
        }
    }
    homes.push(Home {
        run: Run {
            dir: run.dir.clone(),
        },
        session: label,
        own: true,
    });
    Ok((homes, ended))
}

/// One reported bug, and how far its notice came.
struct Notice {
    run: Run,
    mark: String,
    name: String,
    /// What the debugger gets, whole.
    text: String,
    filed: String,
    /// Printed by this session's `inbox`.
    shown: bool,
    passed: bool,
    /// In the hand-back of a session that handed back in form.
    handed: bool,
}

/// An entry as [`NOTICES`] names it. One that came to block is another, so
/// that it is told again.
fn mark(entry: &Anomaly) -> String {
    if blocks(entry) {
        format!("{} blocking", entry.entry)
    } else {
        entry.entry.clone()
    }
}

/// Every reported bug of the homes of `run`.
fn notices(run: &Run) -> Result<Vec<Notice>, String> {
    let (homes, ended) = homes(run)?;
    let own = run.session().1;
    let mut found = Vec::new();
    for home in homes {
        let kept = home.run.read_kept(NOTICES)?;
        let entries = [named(&home.run, PUBLIC)?, named(&home.run, PRIVATE)?].concat();
        for entry in entries.iter().filter(|entry| entry.place.contains(MET)) {
            let mark = mark(entry);
            let came = |word: &str, by: &dyn Fn(&str) -> bool| {
                kept.lines().any(|line| {
                    line.strip_prefix(&format!("{mark}\t{word}\t"))
                        .is_some_and(by)
                })
            };
            found.push(Notice {
                name: home.name(&entry.entry),
                text: text_of(&home, entry),
                filed: entry.filed.clone(),
                shown: came(SHOWN, &|id| id == own),
                passed: came(PASSED, &|_| true),
                handed: came(LISTED, &|id| ended.contains(id)),
                run: Run {
                    dir: home.run.dir.clone(),
                },
                mark,
            });
        }
    }
    Ok(found)
}

/// Note `word` of `notice` for the session of `run`.
fn note(run: &Run, notice: &Notice, word: &str) -> Result<(), String> {
    let _lock = hold_run(&notice.run)?;
    let line = format!("{}\t{word}\t{}", notice.mark, run.session().1);
    let kept = notice.run.read_kept(NOTICES)?;
    if kept.lines().any(|known| known == line) {
        return Ok(());
    }
    notice.run.write(NOTICES, &format!("{kept}{line}\n"))
}

/// The notice of `entry`: what the debugger gets, whole. A private one names
/// its file alone.
fn text_of(home: &Home, entry: &Anomaly) -> String {
    let (session, name) = (&home.session, &entry.entry);
    if name.starts_with('P') {
        let file = home.run.dir.join(PRIVATE).display().to_string();
        let number = name.replacen('P', "A", 1);
        return format!("larch bug {name} of session {session}: private, entry {number} of {file}");
    }
    let filed = if entry.filed == OPEN {
        "none known"
    } else {
        &entry.filed
    };
    format!(
        "larch bug {name} of session {session}: {}; where: {}; instead: {}; issue: {filed}",
        entry.what, entry.place, entry.instead
    )
}

/// One report of a bug of larch.
pub struct Report<'a> {
    pub what: &'a str,
    pub place: &'a str,
    pub instead: &'a str,
    /// Who met it: an agent's description.
    pub by: &'a str,
    pub step: Option<&'a str>,
    pub blocking: bool,
    pub private: bool,
}

impl Report<'_> {
    /// Who met it, on which step, and whether it blocks.
    fn met(&self) -> String {
        let mut met = vec![format!("by {}", one_line(self.by))];
        met.extend(self.step.map(|step| format!("step {}", one_line(step))));
        met.push(
            if self.blocking {
                BLOCKING
            } else {
                "not blocking"
            }
            .to_owned(),
        );
        met.join(", ")
    }
}

/// Log `report` once: a second one with the same words is the first one's.
/// One that newly blocks makes that entry blocking and adds who met it and
/// what they did instead. The line of a known private one leaves out what it
/// is filed as, whose reason may hold the evidence.
///
/// # Errors
/// Fails when the run's records can't be locked, read or written.
pub fn log(run: &Run, report: &Report<'_>) -> Result<String, String> {
    let _lock = hold_run(run)?;
    let file = if report.private { PRIVATE } else { PUBLIC };
    let what = one_line(report.what);
    let place = one_line(report.place);
    let mut entries = named(run, file)?;
    // The first report's words are kept. An entry that no report made is no
    // report's.
    if let Some(known) = entries
        .iter_mut()
        .find(|entry| entry.what == what && told_place(&entry.place) == Some(&place))
    {
        let line = if report.private {
            format!("anomaly {} known", known.entry)
        } else {
            format!("anomaly {} known {}", known.entry, known.filed)
        };
        if report.blocking && !blocks(known) {
            let met = known.place.strip_suffix(']').unwrap_or(&known.place);
            known.place = format!("{met}; {}]", report.met());
            known.instead = format!(
                "{}; {}: {}",
                known.instead,
                one_line(report.by),
                one_line(report.instead)
            );
            rewrite(run, file, &entries)?;
        }
        return Ok(line);
    }
    let place = format!("{place}{MET}{}]", report.met());
    let number = if report.private {
        let mut text = run.read_kept(PRIVATE)?;
        let number = larch_core::implement_epic::found::next_anomaly(&text);
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&anomaly_entry(number, &what, &place, report.instead, OPEN));
        run.write(PRIVATE, &text)?;
        format!("P{number}")
    } else {
        format!(
            "A{}",
            steps::add_anomaly(run, &what, &place, report.instead, OPEN)?
        )
    };
    Ok(format!("anomaly {number} {OPEN}"))
}

/// What stands between a place as told and who met the bug there, and the
/// last word there of one that blocks.
const MET: &str = " [met ";
const BLOCKING: &str = "blocking";

/// The place a report told; `None` of an entry that no report made.
fn told_place(place: &str) -> Option<&str> {
    place.rsplit_once(MET).map(|(told, _)| told)
}

fn blocks(entry: &Anomaly) -> bool {
    entry.place.ends_with(&format!(", {BLOCKING}]"))
}

/// `anomaly` in a debugged run: log a bug, name an entry's issue
/// (`--entry --filed`), or list the notices for the hand-back (`--open`).
///
/// # Errors
/// Refuses an unknown entry, an outcome that is none, a report that names
/// nobody, and a failed write.
pub fn anomaly(run: &Run, args: &AnomalyArgs) -> Verb {
    if args.open {
        return open_lines(run).map(Outcome::ok);
    }
    if let (Some(entry), Some(filed)) = (&args.entry, &args.filed) {
        return settle(run, entry, filed).map(|line| Outcome::ok(vec![line]));
    }
    let (Some(what), Some(place), Some(instead)) = (&args.what, &args.place, &args.instead) else {
        return Err("anomaly needs --what, --where and --instead".to_owned());
    };
    // With nobody named, it is an outage or the like, not a bug to repair,
    // and it is published.
    let Some(by) = &args.by else {
        if reports(args) {
            return Err(
                "anomaly: --step, --blocking and --private are a report's: name who met it with --by; nothing written"
                    .to_owned(),
            );
        }
        let number = steps::log_anomaly(run, what, place, instead, "- no bug of larch reported")?;
        return Ok(Outcome::ok(vec![format!("anomaly A{number} -")]));
    };
    let report = Report {
        what,
        place,
        instead,
        by,
        step: args.step.as_deref(),
        blocking: args.blocking,
        private: args.private,
    };
    Ok(Outcome::ok(vec![log(run, &report)?]))
}

/// Whether `args` has an option that only a report to a debugger takes.
pub const fn reports(args: &AnomalyArgs) -> bool {
    args.by.is_some() || args.step.is_some() || args.blocking || args.private
}

/// `anomaly --open`: each notice with no issue or not sent, for the
/// hand-back, in at most [`NOTICE_LINES`] lines. Past that many, notices
/// share a line. One that an earlier session's hand-back held is not in it.
fn open_lines(run: &Run) -> Result<Vec<String>, String> {
    let left = left(run)?;
    left.listed(run)?;
    let lines = left.lines();
    Ok(if lines.is_empty() {
        vec!["open none".to_owned()]
    } else {
        lines
    })
}

/// The notices that a hand-back must have.
#[derive(Default)]
pub struct Left(Vec<Notice>);

/// Each notice with no issue or not sent, without those that an earlier
/// session's hand-back held.
///
/// # Errors
/// Fails on a record that can't be read.
pub fn left(run: &Run) -> Result<Left, String> {
    let mut found = notices(run)?;
    found.retain(|notice| !notice.handed && (notice.filed == OPEN || !notice.passed));
    Ok(Left(found))
}

impl Left {
    /// Their lines, at most [`NOTICE_LINES`], none where nothing is open.
    pub fn lines(&self) -> Vec<String> {
        let mut lines = vec![Vec::new(); self.0.len().min(NOTICE_LINES)];
        let shared = lines.len();
        for (index, notice) in self.0.iter().enumerate() {
            lines[index * shared / self.0.len()].push(notice.text.as_str());
        }
        lines.iter().map(|texts| texts.join(" || ")).collect()
    }

    /// Note that the hand-back of `run`'s session has them.
    ///
    /// # Errors
    /// Fails at the first that can't be noted, so that a held lock is waited
    /// for once. The next session tells it and those after it again.
    pub fn listed(&self, run: &Run) -> Result<(), String> {
        self.0
            .iter()
            .try_for_each(|notice| note(run, notice, LISTED))
    }
}

/// Name what became of `entry`: its issue, the entry it repeats, or `none:`
/// and why it was no bug of larch.
fn settle(run: &Run, entry: &str, filed: &str) -> Result<String, String> {
    let (homes, _) = homes(run)?;
    let find = |name: &str| -> Result<Option<(&Home, String)>, String> {
        for home in &homes {
            if let Some(entry) = home.entry(name)? {
                return Ok(Some((home, entry)));
            }
        }
        Ok(None)
    };
    let Some((home, own)) = find(entry)? else {
        return Err(format!("anomaly: no entry {entry}; nothing changed"));
    };
    let why = filed
        .strip_prefix("none: ")
        .is_some_and(|why| !why.trim().is_empty());
    let filed = if is_issue_ref(filed) {
        filed.to_owned()
    } else if why {
        format!("- {}", one_line(filed))
    } else if let Some((other, repeated)) =
        find(filed)?.filter(|(other, repeated)| other.session != home.session || *repeated != own)
    {
        if other.session == home.session {
            format!("- {repeated}")
        } else {
            format!("- {repeated} of session {}", other.session)
        }
    } else {
        return Err(format!(
            "anomaly: `{filed}` is no issue `<owner>/<repo>#<n>`, no other entry and no `none: <why>`; nothing changed"
        ));
    };
    let _lock = hold_run(&home.run)?;
    let mut all = named(&home.run, file_of(&own))?;
    for known in all.iter_mut().filter(|known| known.entry == own) {
        known.filed.clone_from(&filed);
    }
    rewrite(&home.run, file_of(&own), &all)?;
    Ok(format!("anomaly {entry} {filed}"))
}

/// The notices not sent yet, those of an earlier session that its hand-back
/// did not hold among them. One that names an issue already is told too: the
/// debugger repairs nothing that a step owns.
fn waiting(run: &Run) -> Result<Vec<Notice>, String> {
    let mut found = notices(run)?;
    found.retain(|notice| !notice.passed && !notice.handed);
    Ok(found)
}

/// `watch`'s lines: each waiting notice that `inbox` did not print yet. One
/// whose send failed ends no further `watch`.
///
/// # Errors
/// Fails on a record that can't be read.
pub fn watched(run: &Run) -> Result<Vec<String>, String> {
    let waiting = waiting(run)?;
    let new = waiting.iter().filter(|notice| !notice.shown);
    Ok(new
        .map(|notice| format!("notice {}", notice.name))
        .collect())
}

/// The notices that the `session` command has yet to hand over, each with its
/// name, what tells it from the same one before it came to block, and its text.
///
/// # Errors
/// Fails on a record that can't be read.
pub fn due(run: &Run) -> Result<Vec<[String; 3]>, String> {
    let waiting = waiting(run)?.into_iter().filter(|notice| !notice.shown);
    Ok(waiting
        .map(|notice| [notice.name, notice.mark, notice.text])
        .collect())
}

/// Note that the `session` command hands over the notice `name`: it does so
/// once, whatever becomes of it.
///
/// # Errors
/// Fails on a record that can't be read or written.
pub fn handed_over(run: &Run, name: &str) -> Result<(), String> {
    let waiting = waiting(run)?;
    let notice = waiting.iter().find(|notice| notice.name == name);
    notice.map_or(Ok(()), |notice| note(run, notice, SHOWN))
}

/// `inbox`'s lines: each waiting notice, whole. None where the `session`
/// command hands them over.
///
/// # Errors
/// Fails on a record that can't be read or written.
pub fn inbox_lines(run: &Run) -> Result<Vec<String>, String> {
    if protocol::drives_session(run.protocol()?) {
        return Ok(Vec::new());
    }
    let waiting = waiting(run)?;
    for notice in waiting.iter().filter(|notice| !notice.shown) {
        note(run, notice, SHOWN)?;
    }
    Ok(waiting
        .iter()
        .map(|notice| format!("notice\t{}\t{}", notice.name, notice.text))
        .collect())
}

/// Whether `id` names an entry, as [`Home::name`] gives it, and no word, report
/// or job.
pub fn is_entry(id: &str) -> bool {
    let entry = id.rsplit('.').next().unwrap_or(id);
    let number = entry.strip_prefix(['A', 'P']);
    number.is_some_and(|number| number.parse::<u32>().is_ok())
}

/// Mark the notices among `done` as sent, and return the other ids. One that
/// came to block since `inbox` printed it stays, and is printed again.
///
/// # Errors
/// Refuses an entry the run does not have, and a failed write.
pub fn pass_on(run: &Run, done: &[String]) -> Result<Vec<String>, String> {
    let (ours, rest): (Vec<String>, Vec<String>) =
        done.iter().cloned().partition(|id| is_entry(id));
    if ours.is_empty() {
        return Ok(rest);
    }
    let all = notices(run)?;
    let mut sent = Vec::new();
    for id in ours {
        let notice = all
            .iter()
            .find(|notice| notice.name == id)
            .ok_or_else(|| format!("inbox: no {id} is recorded; nothing marked"))?;
        sent.push(notice);
    }
    for notice in sent
        .into_iter()
        .filter(|notice| notice.shown && !notice.passed)
    {
        note(run, notice, PASSED)?;
    }
    Ok(rest)
}

/// Log each `larch-bug:` and `larch-bug-private:` line a reviewer CLI wrote
/// before its answer's opening marker, in a debugged run: what a call printed
/// about it, with no word of a private one. `dir` is the step's directory or
/// the work's.
pub fn from_reviewer(dir: &Path, by: &str, answer: &str) -> Vec<String> {
    // What follows a private key's BEGIN mark is never kept or shown (#10119).
    if larch_core::private_key_line(answer).is_some() {
        return Vec::new();
    }
    let open = larch_core::implement_epic::panel_answer::OPEN;
    let told: Vec<(bool, &str)> = answer
        .lines()
        .take_while(|line| line.trim_end() != open)
        .filter_map(|line| {
            let public = line.strip_prefix(REVIEWER_LINE).map(|text| (false, text));
            public.or_else(|| line.strip_prefix(PRIVATE_LINE).map(|text| (true, text)))
        })
        .collect();
    let Ok((run, step)) = steps::step_of(dir) else {
        return Vec::new();
    };
    if told.is_empty() {
        return Vec::new();
    }
    match debugged(&run) {
        Ok(true) => {}
        Ok(false) => return Vec::new(),
        Err(why) => return vec![format!("unrecorded larch-bug {why}")],
    }
    told.into_iter()
        .map(|(private, line)| {
            let mut parts = line.splitn(3, " | ");
            let report = Report {
                what: parts.next().unwrap_or_default(),
                place: parts.next().unwrap_or("its review call"),
                instead: parts.next().unwrap_or("not said"),
                by,
                step: Some(&step),
                blocking: false,
                private,
            };
            log(&run, &report).unwrap_or_else(|why| {
                if private {
                    format!("unrecorded larch-bug-private {why}")
                } else {
                    format!("unrecorded larch-bug {why}: {}", one_line(line))
                }
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use larch_core::implement_epic::{
        ledger::{LedgerRow, render_ledger},
        looping::{HANDBACK_LINES, parse_session_for},
    };

    /// A run of session 4, its loop noted for the debugger's session `id`.
    fn run(id: &str) -> (tempfile::TempDir, Run) {
        let temp = tempfile::tempdir().expect("temp");
        let (looped, dir) = (temp.path().join("loop"), temp.path().join("run"));
        for made in [looped.clone(), dir.join("steps/s1")] {
            fs::create_dir_all(made).expect("directory");
        }
        note_session(&looped, id).expect("noted");
        let run = Run { dir };
        run.write("epic", "o/r#1\n").expect("epic");
        run.write("protocol", "2\n").expect("protocol");
        run.write("session", "4 key-4\n").expect("session");
        run.write(RUN_TSV, &format!("loop\t{}\n", looped.display()))
            .expect("run.tsv");
        (temp, run)
    }

    fn bug(run: &Run, what: &str, by: &str, private: bool) -> String {
        let report = Report {
            what,
            place: "larch land",
            instead: "ran it again",
            by,
            step: Some("s1"),
            blocking: false,
            private,
        };
        log(run, &report).expect("logged")
    }

    fn open(run: &Run) -> Vec<String> {
        open_lines(run).expect("open")
    }

    /// A debugged run stays one when a later session starts, and a note that
    /// can't be read is no missing debugger.
    #[test]
    fn a_run_stays_debugged_and_an_unread_note_is_an_error() {
        let (temp, run) = run("key-4");
        let looped = temp.path().join("loop");
        note_session(&looped, "key-5").expect("noted");
        assert_eq!(debugged(&run), Ok(true));
        fs::write(looped.join(DEBUGGED), [0xff, b'\n']).expect("damaged");
        debugged(&run).expect_err("unread");
        brief_part(&run, ("s1", false, "s1 own"), Some("/none")).expect_err("unread");
        let answer = "larch-bug-private: a token leaks | a | b\n<<<IMPLEMENT-EPIC-ANSWER\n";
        let told = from_reviewer(&run.dir.join("steps/s1"), "review codex", answer);
        assert!(told[0].starts_with("unrecorded larch-bug "), "{told:?}");
        assert!(!told[0].contains("token"), "{told:?}");
        // #10119: nothing of an answer with a private key's BEGIN mark is told.
        let mark = ["-----BEGIN ", "PRIVATE KEY-----"].concat();
        let answer = format!("larch-bug: {mark} MADE-UP-KEY | a | b\n{answer}");
        let dir = run.dir.join("steps/s1");
        assert_eq!(from_reviewer(&dir, "review codex", &answer), [""; 0]);
    }

    /// An outage in the same words swallows no report, and a report that
    /// newly blocks is told again, with who met it.
    #[test]
    fn a_repeated_report_that_blocks_is_told_again() {
        let (_temp, run) = run("key-4");
        steps::log_anomaly(&run, "land fails", "larch land", "waited", "-").expect("outage");
        assert_eq!(
            bug(&run, "land fails", "s1 own", false),
            format!("anomaly A2 {OPEN}")
        );
        inbox_lines(&run).expect("inbox");
        pass_on(&run, &["A2".into()]).expect("sent");
        assert_eq!(watched(&run), Ok(Vec::new()));
        let blocking = Report {
            what: "land fails",
            place: "larch land",
            instead: "stopped",
            by: "s2 own",
            step: Some("s2"),
            blocking: true,
            private: false,
        };
        for _ in 0..2 {
            let line = log(&run, &blocking).expect("logged");
            assert_eq!(line, format!("anomaly A2 known {OPEN}"));
        }
        assert_eq!(watched(&run), Ok(vec!["notice A2".to_owned()]));
        // Marked before `inbox` printed it so, it stays.
        pass_on(&run, &["A2".into()]).expect("not sent");
        let told = inbox_lines(&run).expect("inbox");
        assert_eq!(told.len(), 1);
        assert!(
            told[0].contains(
                "where: larch land [met by s1 own, step s1, not blocking; by s2 own, step s2, blocking]; instead: ran it again; s2 own: stopped; issue: none known"
            ),
            "{told:?}"
        );
        pass_on(&run, &["A2".into()]).expect("sent");
        assert_eq!(inbox_lines(&run), Ok(Vec::new()));
        assert_eq!(named(&run, PUBLIC).expect("entries").len(), 2);
    }

    /// A notice whose send failed ends no further `watch`, comes again with
    /// `inbox`, and is in the hand-back with the issue of the step that owns
    /// it.
    #[test]
    fn a_failed_send_of_a_step_owned_bug_is_in_the_hand_back() {
        let (_temp, run) = run("key-4");
        bug(&run, "land fails", "s1 own", false);
        assert_eq!(watched(&run), Ok(vec!["notice A1".to_owned()]));
        settle(&run, "A1", "o/r#7").expect("settled");
        inbox_lines(&run).expect("inbox");
        assert_eq!(watched(&run), Ok(Vec::new()));
        assert_eq!(inbox_lines(&run).expect("inbox").len(), 1);
        let left = open(&run);
        assert!(left.len() == 1 && left[0].ends_with("; issue: o/r#7"));
        pass_on(&run, &["A1".into()]).expect("sent");
        assert_eq!(open(&run), ["open none"]);
    }

    /// Past the bound the notices share lines, so a hand-back with every one
    /// and an ordinary report is in form.
    #[test]
    fn many_open_notices_fit_the_hand_back() {
        let (_temp, run) = run("key-4");
        for n in 1..=45 {
            bug(&run, &format!("fault {n} fails"), "s1 own", n % 9 == 0);
        }
        let left = open(&run);
        assert_eq!(left.len(), NOTICE_LINES);
        let text = format!(
            "session: 4\nverdict: next\nrun: /r\ncontinuation: /c\nsummary: none\nwhy: w\n{}\n{}",
            left.join("\n"),
            "a line of the report\n".repeat(HANDBACK_LINES - 6 - NOTICE_LINES)
        );
        let report = parse_session_for(&text, 4, 2).expect("in form").report;
        for (kind, count) in [('A', 40), ('P', 5)] {
            for n in 1..=count {
                let start = format!("larch bug {kind}{n} of session 4: ");
                assert_eq!(report.matches(&start).count(), 1, "{start}");
            }
        }
    }

    /// Another debugged run of the loop of `run`: session `n`, and the
    /// ledger's `verdicts` of sessions 1 and on.
    fn session(first: &Run, n: u32, verdicts: &[&str]) -> Run {
        let root = first.dir.parent().expect("root");
        let (looped, dir) = (root.join("loop"), root.join(format!("o-r-1-key-{n}")));
        let rows: Vec<LedgerRow> = (1..)
            .zip(verdicts)
            .map(|(session, verdict)| LedgerRow {
                session,
                id: format!("key-{session}"),
                loop_id: "l".to_owned(),
                launched: "2026-12-01T00:00:00.000Z".to_owned(),
                continuation: "epic".to_owned(),
                verdict: (*verdict).to_owned(),
                why: "-".to_owned(),
            })
            .collect();
        write_atomic(&looped.join("sessions.tsv"), &render_ledger(&rows)).expect("ledger");
        fs::create_dir_all(&dir).expect("run");
        let made = Run { dir };
        made.write("epic", "o/r#1\n").expect("epic");
        made.write("protocol", "2\n").expect("protocol");
        made.write("session", &format!("{n} key-{n}\n"))
            .expect("session");
        made.write(
            RUN_TSV,
            &format!(
                "loop\t{}\nepic\to/r#1\nsession\t{n}\nid\tkey-{n}\nstarted\t{n}\n",
                looped.display()
            ),
        )
        .expect("run.tsv");
        note_session(&looped, &format!("key-{n}")).expect("noted");
        Run::open(&made.dir).expect("run")
    }

    /// What a session that broke off left goes to the next one, once, and so
    /// does what an agent of it logs later. What a hand-back in form held
    /// does not come again.
    #[test]
    fn a_broken_sessions_notices_reach_the_next_session_once() {
        let (_temp, base) = run("key-9");
        let one = session(&base, 1, &["-"]);
        for what in ["sent", "shown", "unseen"] {
            bug(&one, what, "s1 own", false);
        }
        inbox_lines(&one).expect("inbox");
        pass_on(&one, &["A1".into()]).expect("sent");
        // Its hand-back, with every entry, was out of form.
        assert_eq!(open(&one).len(), 3);
        let two = session(&base, 2, &["broken", "-"]);
        bug(&two, "its own", "s1 own", false);
        assert_eq!(
            watched(&two),
            Ok(["1.A2", "1.A3", "A1"]
                .map(|id| format!("notice {id}"))
                .to_vec())
        );
        bug(&one, "a late secret", "s2 own", true);
        let told = inbox_lines(&two).expect("inbox");
        assert_eq!(told.len(), 4);
        assert!(told[0].starts_with("notice\t1.A2\tlarch bug A2 of session 1: shown;"));
        assert!(told[2].starts_with("notice\t1.P1\t") && !told[2].contains("secret"));
        let all = ["1.A2", "1.A3", "1.P1", "A1"].map(str::to_owned);
        pass_on(&two, &all).expect("sent");
        assert_eq!(inbox_lines(&two), Ok(Vec::new()));
        pass_on(&two, &["2.A1".into()]).expect_err("no such name");
        settle(&two, "1.A2", "o/r#7").expect("settled");
        settle(&two, "1.A3", "A1").expect("a repeat");
        assert!(one.read(PUBLIC).contains("Filed as: - A1 of session 2\n"));
        let left = open(&two);
        assert_eq!(left.len(), 3, "{left:?}");
        // The second session's hand-back was in form.
        let three = session(&base, 3, &["broken", "next", "-"]);
        assert_eq!(inbox_lines(&three), Ok(Vec::new()));
        assert_eq!(open(&three), ["open none"]);
        bug(&two, "a straggler", "s2 own", false);
        assert_eq!(watched(&three), Ok(vec!["notice 2.A2".to_owned()]));
    }

    /// #10663: an entry with its session's number is the same one in every session, so
    /// what comes back for an earlier one never lands on this session's own.
    #[test]
    fn an_entry_with_its_session_is_no_other_sessions() {
        let (_temp, base) = run("key-9");
        let one = session(&base, 1, &["-"]);
        let two = session(&base, 2, &["next", "-"]);
        for run in [&one, &two] {
            bug(run, "it fails", "s1 own", false);
        }
        settle(&two, "1.A1", "o/r#7").expect("the earlier one");
        assert!(one.read(PUBLIC).contains("Filed as: o/r#7"));
        assert!(!two.read(PUBLIC).contains("o/r#7"));
        settle(&two, "A1", "2.A1").expect_err("itself");
        settle(&two, "2.A1", "o/r#8").expect("its own");
        assert!(two.read(PUBLIC).contains("Filed as: o/r#8"));
    }

    /// #10663: where one notice can't be marked as listed, all are in the hand-back,
    /// and the next session is told that one again.
    #[test]
    fn a_notice_that_cannot_be_marked_is_listed_and_told_again() {
        use std::os::unix::fs::PermissionsExt as _;
        let (_temp, base) = run("key-9");
        let one = session(&base, 1, &["-"]);
        let two = session(&base, 2, &["broken", "-"]);
        for (run, what) in [(&two, "the second"), (&one, "the first")] {
            bug(run, what, "s1 own", false);
        }
        let mode = |mode| {
            fs::set_permissions(&two.dir, fs::Permissions::from_mode(mode)).expect("mode");
        };
        // After the earlier one was marked.
        mode(0o555);
        let shut = fs::write(two.dir.join("probe"), "").is_err();
        let left = left(&two).expect("read");
        let noted = left.listed(&two);
        mode(0o755);
        assert_eq!(left.lines().len(), 2);
        assert_eq!(noted.is_err(), shut);
        let three = session(&base, 3, &["broken", "next", "-"]);
        // The mode stops nobody who may write everything.
        let again: &[&str] = if shut { &["notice 2.A1"] } else { &[] };
        assert_eq!(watched(&three).expect("read"), again);
    }

    /// #10081: the reports of an earlier session whose directory can't be read
    /// are unknown, and said to be.
    #[test]
    fn an_unread_run_directory_drops_no_report() {
        use std::os::unix::fs::PermissionsExt as _;
        let (_temp, base) = run("key-9");
        let one = session(&base, 1, &["-"]);
        bug(&one, "unseen", "s1 own", false);
        let two = session(&base, 2, &["broken", "-"]);
        let mode = |mode| {
            fs::set_permissions(&one.dir, fs::Permissions::from_mode(mode)).expect("mode");
        };
        mode(0o000);
        let shut = fs::read_dir(&one.dir).is_err();
        let told = watched(&two);
        let left = settle(&two, "1.A1", "o/r#7");
        mode(0o755);
        // The mode stops nobody who may read everything.
        if shut {
            for refused in [told.expect_err("unread"), left.expect_err("unread")] {
                assert!(refused.contains("o-r-1-key-1/run.tsv"), "{refused}");
            }
        }
        assert_eq!(watched(&two), Ok(vec!["notice 1.A1".to_owned()]));
    }

    /// Two runs of one session have an `A1` each: their notices name different
    /// ones, the same in the next session as in their own.
    #[test]
    fn two_runs_of_one_session_keep_different_notice_names() {
        let (_temp, base) = run("key-9");
        let one = session(&base, 1, &["-"]);
        let dir = base.dir.with_file_name("run-1-2");
        fs::create_dir_all(&dir).expect("run");
        for file in ["epic", "session"] {
            fs::copy(one.dir.join(file), dir.join(file)).expect("copied");
        }
        let pairs = one.read(RUN_TSV).replace("started\t1\n", "started\t2\n");
        let again = Run::open(&dir).expect("run");
        again.write(RUN_TSV, &pairs).expect("run.tsv");
        bug(&one, "land fails", "s1 own", false);
        bug(&again, "watch fails", "s1 own", false);
        let first = "larch bug A1 of session 1: land fails;";
        let second = "larch bug A1 of session 1-2: watch fails;";
        let two = session(&base, 2, &["broken", "-"]);
        for (run, names) in [
            (&one, ["A1", "1-2.A1"]),
            (&again, ["1.A1", "A1"]),
            (&two, ["1.A1", "1-2.A1"]),
        ] {
            let told: Vec<String> = notices(run)
                .expect("notices")
                .iter()
                .map(|notice| format!("{} {}", notice.name, notice.text))
                .collect();
            assert_eq!(told.len(), 2, "{told:?}");
            for start in [
                format!("{} {first}", names[0]),
                format!("{} {second}", names[1]),
            ] {
                assert!(told.iter().any(|line| line.starts_with(&start)), "{told:?}");
            }
        }
        // One that repeats the other run's says which run that is.
        settle(&again, "1.A1", "A1").expect("a repeat");
        assert!(one.read(PUBLIC).contains("Filed as: - A1 of session 1-2\n"));
    }

    /// Acceptance 2, 3 and 5: the same bug from two agents is one entry and
    /// one notice; passed on, it stays open until it names its issue.
    #[test]
    fn a_bug_is_told_once_and_stays_open_until_it_names_its_issue() {
        let (_temp, run) = run("key-4");
        assert_eq!(
            bug(&run, "land fails", "s1 own", false),
            format!("anomaly A1 {OPEN}")
        );
        assert_eq!(
            bug(&run, "land fails", "s2 own", false),
            format!("anomaly A1 known {OPEN}")
        );
        let told = inbox_lines(&run).expect("inbox");
        assert_eq!(told.len(), 1);
        assert!(told[0].contains("land fails") && told[0].contains("by s1 own"));
        assert_eq!(
            pass_on(&run, &["A1".into(), "w2".into()]),
            Ok(vec!["w2".into()])
        );
        assert_eq!(inbox_lines(&run), Ok(Vec::new()));
        assert_eq!(open(&run).len(), 1, "the hand-back repeats it");
        assert!(settle(&run, "A1", "fixed").is_err());
        assert!(settle(&run, "A9", "o/r#7").is_err());
        settle(&run, "A1", "o/r#7").expect("settled");
        assert_eq!(open(&run), ["open none"]);
        assert!(run.read(PUBLIC).contains("Filed as: o/r#7\n"));
        // Met again later, it is the same bug, with its issue.
        assert_eq!(
            bug(&run, "land fails", "s3 own", false),
            "anomaly A1 known o/r#7"
        );
    }

    /// Acceptance 7: private evidence is in no published file or notice.
    #[test]
    fn a_private_bug_reaches_neither_the_epic_nor_the_notice() {
        let (_temp, run) = run("key-4");
        bug(&run, "a token leaks", "s1 own", true);
        assert_eq!(run.read(PUBLIC), "");
        let told = inbox_lines(&run).expect("inbox");
        assert!(told[0].starts_with("notice\tP1\t"));
        assert!(!told[0].contains("token") && told[0].contains(PRIVATE));
        pass_on(&run, &["P1".into()]).expect("sent");
        settle(&run, "P1", "none: a slip").expect("settled");
        assert_eq!(open(&run), ["open none"]);
    }

    /// Acceptance 6: another session's note, or none, is no debugger.
    #[test]
    fn a_run_without_a_debugger_tells_nothing() {
        let (_temp, run) = run("key-3");
        assert_eq!(debugged(&run), Ok(false));
        assert_eq!(inbox_lines(&run), Ok(Vec::new()));
        assert_eq!(
            brief_part(&run, ("s1", false, "s1 own"), Some("/none")),
            Ok(String::new())
        );
        let answer = "larch-bug: x | y | z\n<<<IMPLEMENT-EPIC-ANSWER\n";
        assert_eq!(
            from_reviewer(&run.dir.join("steps/s1"), "review codex", answer,).len(),
            0
        );
    }

    /// A reviewer's lines before its marker are its reports; its findings,
    /// and a line inside the answer, are not.
    #[test]
    fn a_reviewers_report_stands_beside_its_answer() {
        let (_temp, run) = run("key-4");
        let answer = "larch-bug: no heads file | heads | read the patch\n<<<IMPLEMENT-EPIC-ANSWER\nlarch-bug: a claim | a | b\nIMPLEMENT-EPIC-ANSWER>>>\n";
        let dir = run.dir.join("steps/s1");
        let told = from_reviewer(&dir, "review codex", answer);
        assert_eq!(told, [format!("anomaly A1 {OPEN}")]);
        assert_eq!(named(&run, PUBLIC).expect("entries").len(), 1);
        // The private form reaches neither the epic, the call's lines nor the
        // notice.
        let answer =
            "larch-bug-private: a token leaks | the brief | stopped\n<<<IMPLEMENT-EPIC-ANSWER\n";
        let told = from_reviewer(&dir, "review codex", answer);
        assert_eq!(told, [format!("anomaly P1 {OPEN}")]);
        assert!(run.read(PRIVATE).contains("a token leaks"));
        assert!(!run.read(PUBLIC).contains("token"));
        assert!(!inbox_lines(&run).expect("inbox").concat().contains("token"));
        // Nor does the line of a repeat, whatever the entry is filed as.
        settle(&run, "P1", "none: the token was a test's").expect("settled");
        let told = from_reviewer(&dir, "review opus", answer);
        assert_eq!(told, ["anomaly P1 known"]);
        // Nor does a write that fails say it.
        fs::remove_file(run.dir.join(PRIVATE)).expect("removed");
        fs::create_dir(run.dir.join(PRIVATE)).expect("in its place");
        let told = from_reviewer(&dir, "review codex", answer);
        assert!(told[0].starts_with("unrecorded larch-bug-private "));
        assert!(!told[0].contains("token"), "{told:?}");
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let part = brief_part(&run, ("s1", false, "s1 fix 2"), root.to_str());
        let part = part.expect("part");
        assert!(
            part.contains("--by \"s1 fix 2\"") && !part.contains("{{"),
            "{part}"
        );
    }
}
