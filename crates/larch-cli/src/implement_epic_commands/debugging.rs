//! Bugs of larch that a run under `/run-and-debug` meets (#9915).
//!
//! `loop-start` notes the session it started for a debugger. The run's
//! agents then log each bug of larch with `anomaly`, the reviewer CLIs in a
//! line beside their answer, and `watch` and `inbox` hand the session a
//! notice of each to pass on. An entry stays open until it names its issue.
//! A run with no debugger never comes here.

use super::{
    AnomalyArgs, Outcome, Run, Verb,
    binding::Pace,
    ledger::RUN_TSV,
    ledger::read_pairs,
    operator_answers::{LedgerLock, hold_ledger},
    steps, write_atomic,
};
use larch_core::implement_epic::{
    brief::Role,
    found::anomaly_entry,
    records::{Anomaly, parse_anomalies},
    table::{is_issue_ref, one_line},
};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

/// The file of the loop directory that holds the id of the newest session
/// started for a debugger.
const DEBUGGED: &str = "debugged";
/// The published entries `A<n>`, and the private ones `P<n>`, which no
/// checkpoint reads.
const PUBLIC: &str = "anomalies.md";
const PRIVATE: &str = "private-anomalies.md";
/// The entries passed on, one a line.
const PASSED: &str = "notices-passed";
/// What an open entry is filed as.
const OPEN: &str = "- for the debugger";
/// The start of a reviewer's line about a bug of larch.
pub const REVIEWER_LINE: &str = "larch-bug: ";

/// Run `start`, a `loop-start`, and note the session it printed as a
/// debugger's when the lifecycle context `parent` is `/run-and-debug`'s.
///
/// # Errors
/// Refuses a context that can't be read before `start` runs, and fails as
/// `start` does, or on a note that can't be written.
pub fn started(
    parent: Option<&Path>,
    start: impl FnOnce() -> Result<Vec<String>, String>,
) -> Result<Vec<String>, String> {
    let debugged = parent.map_or(Ok(false), is_debugger)?;
    let lines = start()?;
    if debugged {
        note_session(&lines)?;
    }
    Ok(lines)
}

fn is_debugger(file: &Path) -> Result<bool, String> {
    larch_adapters::run_lifecycle::context_skill(file)
        .map(|skill| skill == "run-and-debug")
        .map_err(|error| format!("--parent-context {}: {error}", file.display()))
}

/// Note the session that `loop-start` printed as `lines`. A start handed to
/// another installation has no session and no note.
fn note_session(lines: &[String]) -> Result<(), String> {
    let value = |key: &str| {
        lines
            .iter()
            .find_map(|line| line.strip_prefix(key)?.strip_prefix('\t'))
    };
    match (value("loop"), value("id")) {
        (Some(dir), Some(id)) => write_atomic(&Path::new(dir).join(DEBUGGED), &format!("{id}\n")),
        _ => Ok(()),
    }
}

/// Whether a debugger started this run's session.
pub fn debugged(run: &Run) -> bool {
    read_pairs(&run.dir.join(RUN_TSV))
        .get("loop")
        .and_then(|dir| fs::read_to_string(PathBuf::from(dir).join(DEBUGGED)).ok())
        .is_some_and(|id| id.trim() == run.session().1)
}

/// `start-run`'s lines past the run's own: what an earlier session left, and
/// `debugged` when a debugger started this one.
pub fn start_lines(run: &Run) -> Vec<String> {
    let mut lines = super::recovering::start_lines(run);
    lines.extend(debugged(run).then(|| "debugged".to_owned()));
    lines
}

/// The part of a brief that tells an agent of a debugged run how to report,
/// or nothing.
///
/// # Errors
/// Names a reference that can't be read.
pub fn brief_part(
    run: &Run,
    (step, role, by): (&str, Role, &str),
    root: Option<&str>,
) -> Result<String, String> {
    let root = root.unwrap_or_default();
    if !debugged(run) {
        return Ok(String::new());
    }
    let name = if role.is_panel() {
        "bug-report-cli.md"
    } else {
        "bug-report.md"
    };
    let path = Path::new(root)
        .join("skills/implement-epic/references/v2")
        .join(name);
    let text = fs::read_to_string(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(format!(
        "\n{}",
        text.replace("${CLAUDE_PLUGIN_ROOT}", root)
            .replace("{{run}}", &run.dir.display().to_string())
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
}

fn entries(run: &Run, file: &str) -> Vec<Anomaly> {
    parse_anomalies(&run.read(file)).0
}

fn file_of(entry: &str) -> &'static str {
    if entry.starts_with('P') {
        PRIVATE
    } else {
        PUBLIC
    }
}

/// The entries of `file`, a private one named `P<n>`.
fn named(run: &Run, file: &str) -> Vec<Anomaly> {
    let mut found = entries(run, file);
    if file == PRIVATE {
        for entry in &mut found {
            entry.entry = entry.entry.replacen('A', "P", 1);
        }
    }
    found
}

fn open(run: &Run) -> Vec<Anomaly> {
    [PUBLIC, PRIVATE]
        .into_iter()
        .flat_map(|file| named(run, file))
        .filter(|entry| entry.filed == OPEN)
        .collect()
}

/// The notice of `entry`: what the debugger gets, whole. A private one names
/// its file alone.
fn notice(run: &Run, entry: &Anomaly) -> String {
    let (session, name) = (run.session().0, &entry.entry);
    if name.starts_with('P') {
        let file = run.dir.join(PRIVATE).display().to_string();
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

/// Log `report` once: a second one with the same words is the first one's.
///
/// # Errors
/// Fails when the run's records can't be locked or written.
pub fn log(run: &Run, report: &Report<'_>) -> Result<String, String> {
    let _lock = hold_run(run)?;
    let file = if report.private { PRIVATE } else { PUBLIC };
    let what = one_line(report.what);
    let place = one_line(report.place);
    // The place as told, then who met it: the first report's words are kept.
    if let Some(known) = named(run, file)
        .iter()
        .find(|entry| entry.what == what && told_place(&entry.place) == place)
    {
        return Ok(format!("anomaly {} known {}", known.entry, known.filed));
    }
    let mut met = vec![format!("by {}", one_line(report.by))];
    met.extend(report.step.map(|step| format!("step {}", one_line(step))));
    met.push(
        if report.blocking {
            "blocking"
        } else {
            "not blocking"
        }
        .to_owned(),
    );
    let place = format!("{place}{MET}{}]", met.join(", "));
    let number = if report.private {
        let mut text = run.read(PRIVATE);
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

/// What stands between a place as told and who met the bug there.
const MET: &str = " [met ";

fn told_place(place: &str) -> &str {
    place.rsplit_once(MET).map_or(place, |(told, _)| told)
}

/// `anomaly` in a debugged run: log a bug, name an entry's issue
/// (`--entry --filed`), or list the notices still open (`--open`).
///
/// # Errors
/// Refuses an unknown entry, an outcome that is none, and a failed write.
pub fn anomaly(run: &Run, args: &AnomalyArgs) -> Verb {
    if args.open {
        let lines: Vec<String> = open(run).iter().map(|entry| notice(run, entry)).collect();
        return Ok(Outcome::ok(if lines.is_empty() {
            vec!["open none".to_owned()]
        } else {
            lines
        }));
    }
    if let (Some(entry), Some(filed)) = (&args.entry, &args.filed) {
        return settle(run, entry, filed).map(|line| Outcome::ok(vec![line]));
    }
    let (Some(what), Some(place), Some(instead)) = (&args.what, &args.place, &args.instead) else {
        return Err("anomaly needs --what, --where and --instead".to_owned());
    };
    // With nobody named, it is an outage or the like, not a bug to repair.
    let Some(by) = &args.by else {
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

/// Name what became of `entry`: its issue, the entry it repeats, or `none:`
/// and why it was no bug of larch.
fn settle(run: &Run, entry: &str, filed: &str) -> Result<String, String> {
    let _lock = hold_run(run)?;
    let file = file_of(entry);
    let all = named(run, file);
    if !all.iter().any(|known| known.entry == entry) {
        return Err(format!("anomaly: no entry {entry}; nothing changed"));
    }
    let other = filed != entry
        && named(run, file_of(filed))
            .iter()
            .any(|known| known.entry == filed);
    let why = filed
        .strip_prefix("none: ")
        .is_some_and(|why| !why.trim().is_empty());
    if !(other || why || is_issue_ref(filed)) {
        return Err(format!(
            "anomaly: `{filed}` is no issue `<owner>/<repo>#<n>`, no other entry and no `none: <why>`; nothing changed"
        ));
    }
    let filed = if other || why {
        format!("- {}", one_line(filed))
    } else {
        filed.to_owned()
    };
    let text: Vec<String> = all
        .iter()
        .map(|known| {
            let number = known.entry[1..].parse().unwrap_or(0);
            let filed = if known.entry == entry {
                &filed
            } else {
                &known.filed
            };
            anomaly_entry(number, &known.what, &known.place, &known.instead, filed)
        })
        .collect();
    run.write(file, &text.join("\n"))?;
    Ok(format!("anomaly {entry} {filed}"))
}

fn passed(run: &Run) -> BTreeSet<String> {
    run.read(PASSED).lines().map(str::to_owned).collect()
}

/// The entries of a debugged run not passed on yet, each with its notice.
/// One that names an issue already is told too: the debugger repairs
/// nothing that a step owns.
pub fn waiting(run: &Run) -> Vec<(String, String)> {
    if !debugged(run) {
        return Vec::new();
    }
    let passed = passed(run);
    [PUBLIC, PRIVATE]
        .into_iter()
        .flat_map(|file| named(run, file))
        .filter(|entry| entry.place.contains(MET) && !passed.contains(&entry.entry))
        .map(|entry| (entry.entry.clone(), notice(run, &entry)))
        .collect()
}

/// Mark the notices among `done` as passed on, and return the other ids.
///
/// # Errors
/// Refuses an entry the run does not have, and a failed write.
pub fn pass_on(run: &Run, done: &[String]) -> Result<Vec<String>, String> {
    let (ours, rest): (Vec<String>, Vec<String>) = done
        .iter()
        .cloned()
        .partition(|id| id.starts_with(['A', 'P']));
    if !ours.is_empty() {
        let _lock = hold_run(run)?;
        let mut passed = passed(run);
        for id in ours {
            if !named(run, file_of(&id))
                .iter()
                .any(|entry| entry.entry == id)
            {
                return Err(format!("inbox: no {id} is recorded; nothing marked"));
            }
            passed.insert(id);
        }
        let ids: Vec<String> = passed.into_iter().collect();
        run.write(PASSED, &format!("{}\n", ids.join("\n")))?;
    }
    Ok(rest)
}

/// Log each `larch-bug:` line a reviewer CLI wrote before its answer's
/// opening marker, in a debugged run: what a call printed about it.
pub fn from_reviewer(step_dir: &Path, by: &str, answer: &str) -> Vec<String> {
    let Ok((run, step)) = steps::step_of(step_dir) else {
        return Vec::new();
    };
    if !debugged(&run) {
        return Vec::new();
    }
    let open = larch_core::implement_epic::panel_answer::OPEN;
    answer
        .lines()
        .take_while(|line| line.trim_end() != open)
        .filter_map(|line| line.strip_prefix(REVIEWER_LINE))
        .map(|line| {
            let mut parts = line.splitn(3, " | ");
            let report = Report {
                what: parts.next().unwrap_or_default(),
                place: parts.next().unwrap_or("its review call"),
                instead: parts.next().unwrap_or("not said"),
                by,
                step: Some(&step),
                blocking: false,
                private: false,
            };
            log(&run, &report)
                .unwrap_or_else(|why| format!("unrecorded larch-bug {why}: {}", one_line(line)))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A run of session 4, its loop noted for the debugger's session `id`.
    fn run(id: &str) -> (tempfile::TempDir, Run) {
        let temp = tempfile::tempdir().expect("temp");
        let (looped, dir) = (temp.path().join("loop"), temp.path().join("run"));
        for made in [looped.clone(), dir.join("steps/s1")] {
            fs::create_dir_all(made).expect("directory");
        }
        let lines = [format!("loop\t{}", looped.display()), format!("id\t{id}")];
        note_session(&lines).expect("noted");
        let run = Run { dir };
        run.write("epic", "o/r#1\n").expect("epic");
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
        let told = waiting(&run);
        assert_eq!(told.len(), 1);
        assert!(told[0].1.contains("land fails") && told[0].1.contains("by s1 own"));
        assert_eq!(
            pass_on(&run, &["A1".into(), "w2".into()]),
            Ok(vec!["w2".into()])
        );
        assert_eq!(waiting(&run).len(), 0);
        assert_eq!(open(&run).len(), 1, "the hand-back repeats it");
        assert!(settle(&run, "A1", "fixed").is_err());
        assert!(settle(&run, "A9", "o/r#7").is_err());
        settle(&run, "A1", "o/r#7").expect("settled");
        assert_eq!(open(&run).len(), 0);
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
        let told = waiting(&run);
        assert_eq!(told[0].0, "P1");
        assert!(!told[0].1.contains("token") && told[0].1.contains(PRIVATE));
        settle(&run, "P1", "none: a slip").expect("settled");
        assert_eq!(open(&run).len(), 0);
    }

    /// Acceptance 6: another session's note, or none, is no debugger.
    #[test]
    fn a_run_without_a_debugger_tells_nothing() {
        let (_temp, run) = run("key-3");
        assert!(!debugged(&run));
        assert_eq!(waiting(&run).len(), 0);
        assert_eq!(
            brief_part(&run, ("s1", Role::Owner, "s1 own"), Some("/none")),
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
        assert_eq!(entries(&run, PUBLIC).len(), 1);
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let part = brief_part(&run, ("s1", Role::Fixer, "s1 fix 2"), root.to_str());
        let part = part.expect("part");
        assert!(
            part.contains("--by \"s1 fix 2\"") && !part.contains("{{"),
            "{part}"
        );
    }
}
