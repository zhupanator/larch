//! `file-older` (#9574): the older defects that the rounds and checks of an epic's
//! own review send to be filed, and those that the reviews of its done steps left
//! (#10618). The session command files them once their round is settled, and `finish`
//! closes nothing before each has its issue, or stays private.

use super::{Due, PRIVATE, SECURITY, file_judged, is_gone, kept_back, looked, review};
use crate::{
    implement_epic_commands::{
        OlderArgs, Outcome, Run, Verb,
        binding::with_forge,
        epic_snapshot,
        finding::sorted::row,
        read_file, read_optional_file,
        review_first::{elsewhere, filed, is_missing, seek, sent as of_step, unfiled as unsought},
    },
    review_engine_commands::{records::Records, settling::SORTED},
};
use larch_core::{
    implement_epic::{epic_snapshot::renamed, relocation::rename_project, sorting::record::Filing},
    review_engine::claims::Inventory,
};
use std::path::PathBuf;

/// How the lines of [`Sent::read`] begin.
const CLAIMS: &str = "claims ";
const RECORDS: &str = "records ";

/// What one round or check sends.
pub(in crate::implement_epic_commands) struct Sent {
    pub claims: Inventory,
    pub filings: Vec<Filing>,
    /// As in [`Due`].
    pub read: Option<Vec<String>>,
    /// The file of the claims, and the folder of what was said of them.
    pub report: PathBuf,
    pub talk: PathBuf,
}

impl Sent {
    pub fn due(&self) -> Due<'_> {
        Due {
            inventory: &self.claims,
            filings: self.filings.clone(),
            read: self.read.clone(),
        }
    }

    /// The lines that say where the session's agent reads of them.
    pub fn read(&self) -> [String; 2] {
        [
            format!("{CLAIMS}{}", self.report.display()),
            format!("{RECORDS}{}", self.talk.display()),
        ]
    }

    /// The same by the names that the projects have after `moves`.
    pub fn renamed(mut self, moves: &[(String, String)]) -> Result<Self, String> {
        let projects = self.filings.iter_mut().filter_map(|it| it.project.as_mut());
        for project in projects.chain(self.read.iter_mut().flatten()) {
            for (from, to) in moves {
                *project = rename_project(project, from, to);
            }
        }
        self.claims = renamed(&self.claims, moves)?;
        Ok(self)
    }
}

/// Those of every settled round and check, and of each done step's review.
fn sent_by_all(run: &Run) -> Result<Vec<Sent>, String> {
    let mut all = sent(run)?;
    for step in done(run)? {
        all.extend(of_step(run, &step)?);
    }
    Ok(all)
}

/// The steps whose review sends no more.
fn done(run: &Run) -> Result<Vec<String>, String> {
    let steps = run.table()?.steps.into_iter();
    let done = steps.filter(|it| it.state.is_finished());
    Ok(done.map(|it| it.name).collect())
}

/// Those of every settled round and check, by the names that the projects have now.
fn sent(run: &Run) -> Result<Vec<Sent>, String> {
    let read = epic_snapshot::read_by_reviewers(run)?;
    epic_snapshot::with_records(run, |records: &Records<'_>| {
        let mut all = Vec::new();
        for before in records.every()? {
            let held = before.held()?;
            let settled = Some((&held.settlement, held.earlier.as_slice()));
            let filings = Due::of(&held.claims, settled)?.filings;
            let one = Sent {
                report: before.dir.join(SORTED),
                talk: before.dir.clone(),
                claims: held.claims,
                filings,
                read: read.clone(),
            };
            all.push(one.renamed(before.moves)?);
        }
        all.retain(|it| !it.filings.is_empty());
        Ok(all)
    })
}

/// The filings that have no outcome yet, each as `<review> <round> <claim>`. What stays
/// private, and what lies in no one project, has none to get. A done step whose review
/// isn't here has whatever its review sent, until its PRs were asked.
///
/// # Errors
/// Records that can't be read.
pub(in crate::implement_epic_commands) fn open(run: &Run) -> Result<Vec<String>, String> {
    let mut all = Vec::new();
    for sent in sent_by_all(run)? {
        all.extend(unfiled(run, &sent)?);
    }
    for step in done(run)? {
        if is_missing(run, &step)? {
            all.push(format!("{step}, whose review isn't here"));
        }
    }
    Ok(all)
}

/// Those of `sent`, as [`open`] names them.
fn unfiled(run: &Run, sent: &Sent) -> Result<Vec<String>, String> {
    let review = review(run, &sent.claims)?;
    let rows = read_optional_file(&review.rows)?;
    let due = (sent.filings.iter()).filter(|it| !it.private && it.project.is_some());
    let due = due.filter(|it| row(&rows, &it.older).is_none());
    let named = due.map(|it| format!("{} {} {}", review.name, it.older.round, it.older.claim.id));
    Ok(named.collect())
}

/// The filings that go to no forge or are there no more, each with its title and why.
///
/// # Errors
/// As [`open`].
pub(in crate::implement_epic_commands) fn withheld(run: &Run) -> Result<Vec<String>, String> {
    let mut all = Vec::new();
    for Sent {
        claims, filings, ..
    } in sent_by_all(run)?
    {
        let rows = read_optional_file(&review(run, &claims)?.rows)?;
        for it in &filings {
            let why = match row(&rows, &it.older) {
                Some(PRIVATE) => Some(SECURITY),
                Some(issue) if is_gone(run, issue)? => Some("its issue was deleted or moved"),
                _ => kept_back(it),
            };
            all.extend(why.map(|why| format!("{} ({why})", it.older.claim.title)));
        }
    }
    for step in done(run)? {
        if let Some(why) = elsewhere(run, &step)? {
            all.push(format!("what the review of step {step} sent ({why})"));
        }
    }
    Ok(all)
}

/// File what is due, once, and print what the session agent has to look at. `--step`
/// names a review of the epic, such as `@cycle-1`, or of a step, whose filings alone are
/// meant. What waits of a step's is kept for the session with the step, too.
pub fn file_older(args: &OlderArgs) -> Verb {
    let run = Run::open(&args.run)?;
    let looked = args.looked.as_ref();
    let looked = looked.map(|file| looked::parse(&read_file(file)?));
    let looked = looked.transpose()?.unwrap_or_default();
    // No name of a step begins so.
    if let Some(step) = (args.step.as_ref()).filter(|it| !it.starts_with('@')) {
        with_forge(&run.epic(), async |forge, _| {
            seek(forge, &run, step, &args.gone).await
        })?;
        return filed(&run, step, &looked).map(Outcome::ok);
    }
    if args.step.is_none() && !looked.is_empty() {
        return Err("name the review that the answer is for with --step".to_owned());
    }
    let mut all = Vec::new();
    for one in sent(&run)? {
        let name = review(&run, &one.claims)?.name;
        if args.step.as_ref().is_none_or(|step| *step == name) {
            all.push((name, one));
        }
    }
    if let Some(step) = args.step.as_ref().filter(|_| all.is_empty()) {
        return Err(format!(
            "{step} is no review of the epic that sent anything"
        ));
    }
    if let Some(one) = looked
        .iter()
        .find(|it| !all.iter().any(|(_, sent)| sent.due().has(it)))
    {
        return Err(format!(
            "`## {} {}`: the review sends no such defect to be filed",
            one.round, one.claim
        ));
    }
    let mut lines = Vec::new();
    with_forge(&run.epic(), async |forge, _| {
        for (name, sent) in &all {
            let done = file_judged(forge, &run, &sent.due(), &looked).await?.lines;
            let waits = done.iter().any(|it| is_waiting(it));
            lines.extend(done.into_iter().map(|line| format!("{name} {line}")));
            if waits {
                lines.extend(sent.read().map(|line| format!("{name} {line}")));
            }
        }
        if args.step.is_none() {
            for step in done(&run)? {
                // The session's agent has it made again. The other steps don't wait.
                if let Err(why) = seek(forge, &run, &step, &[]).await {
                    unsought(&run.step_dir(&step)?, &why)?;
                    lines.push(format!("{step} failed {why}"));
                }
            }
        }
        Ok::<_, String>(())
    })?;
    if args.step.is_none() {
        for step in done(&run)? {
            let mut waits = false;
            for sent in of_step(&run, &step)? {
                waits |= !unfiled(&run, &sent)?.is_empty();
            }
            if waits {
                let own = filed(&run, &step, &[])?.into_iter();
                lines.extend(own.map(|line| format!("{step} {line}")));
            }
        }
    }
    Ok(Outcome::ok(lines))
}

/// Whether the filing that `line` is about waits for the session agent.
pub(in crate::implement_epic_commands) fn is_waiting(line: &str) -> bool {
    let word = line.split(' ').next();
    word.is_some_and(|it| matches!(it, "look" | "maybe" | "word"))
}

/// What the session agent has to read and answer of the epic's own review, of the lines
/// of [`file_older`]. A step's directory has the step's.
pub(in crate::implement_epic_commands) fn waiting(lines: &mut Vec<String>) {
    lines.retain(|line| {
        let (of, line) = line.split_once(' ').unwrap_or_default();
        let told = [CLAIMS, RECORDS].iter().any(|it| line.starts_with(it));
        of.starts_with('@') && (told || is_waiting(line))
    });
}

#[cfg(test)]
mod of_epic_tests {
    use super::waiting;

    /// What `session.md` calls `claims` and `records` reaches the session's agent.
    #[test]
    fn what_waits_says_where_its_records_are() {
        let all = [
            "@cycle-1 maybe 1 B001 a/b#8",
            "@cycle-1 claims /r/sorted.json",
        ];
        let own = "@cycle-1 records /r";
        let mut lines: Vec<String> = all
            .into_iter()
            .chain([own, "s1 records /r"])
            .map(str::to_owned)
            .collect();
        waiting(&mut lines);
        assert_eq!(lines, [all[0], all[1], own]);
    }
}
