//! What protocol 3's review sends to be filed (#9553, #9565): older defects
//! outside the required work, which its judge or its discussion found.
//!
//! Each becomes one ordinary issue of its project. It is no step and no child of
//! the epic, it has no score and nobody repairs it here. Several children, a
//! later round and the epic's final review may find the same one in other words,
//! and others may have filed it before. So a filing that some open issue may be
//! waits until the session agent has looked at that issue.

mod looked;
pub(in crate::implement_epic_commands) mod of_epic;

use super::{
    filed_by, issue_url, marked_issue,
    sorted::{issue, record_row, row},
};
use crate::implement_epic_commands::{
    Outcome, Run, Verb, epic_snapshot, named_step, progress, read_optional_file, readers::closed_to,
};
use larch_core::{
    implement_epic::{
        epic_snapshot::tree_name,
        forge::{FailureKind, Issue, RunForge},
        found::{FoundKind, labels_for},
        phases::mark_of,
        sorting::record::{Filing, Older, Words, project_read, settled_to_file, to_file},
        table::{StateTable, epic_for, project_of},
    },
    review_engine::{
        claims::Inventory,
        localizing::Audience,
        settled::Settlement,
        settling::Earlier,
        subject::{Digest, Unit},
    },
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    fs,
    io::{ErrorKind, Write as _},
    path::{Path, PathBuf},
};

/// Where a loop keeps the rows of what the reviews sent to be filed: a file for each
/// step, each cycle and each check.
const FILED: &str = "filed";

/// What a row has in an issue's place when the session agent's words told that
/// the defect is about security. Other words don't change that.
const PRIVATE: &str = "private";

const SECURITY: &str = "may be about security";

/// What the session agent says of a filing that waits for it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Looked {
    /// The round of the filing: each round has claims of its own.
    pub round: u32,
    /// The claim or item, as the command named it.
    pub claim: String,
    /// The issues that it read.
    pub at: Vec<String>,
    /// The one of them that is this defect.
    pub same: Option<String>,
    /// The issue in words of its own, where the review's can't be published.
    pub words: Option<Words>,
}

/// Whose review it is, where its rows are kept and what an issue says of it.
struct Review {
    name: String,
    /// The epic, as the marks of this review name it.
    epic: String,
    rows: PathBuf,
    /// Where it was found.
    by: By,
}

/// What found a defect, as its issue says.
enum By {
    /// The review of these PRs.
    Prs(Vec<String>),
    /// A review of the epic.
    Epic { what: &'static str, epic: String },
}

impl By {
    /// The line for an issue of `project`. It names nothing of another project, whose
    /// people may not be the same.
    fn told(&self, project: &str) -> String {
        let own = |it: &&String| project_of(it) == Some(project);
        let (by, older) = match self {
            Self::Prs(prs) => {
                let pr = prs.iter().find(own);
                let pr = pr.map_or("a change of another project", String::as_str);
                (format!("while {pr} was reviewed"), "change")
            }
            Self::Epic { what, epic } => {
                (format!("in {what} of {}", epic_for(epic, project)), "work")
            }
        };
        format!("Found {by}: older than that {older}, so not repaired there. The review says:")
    }
}

/// Where the rows of every review are: beside the records of the epic's own, so that
/// each session of the loop has them.
fn filed_in(run: &Run) -> PathBuf {
    epic_snapshot::folder(run).join(FILED)
}

/// The list of the issues in those rows that somebody took away, a line each.
fn gone_in(run: &Run) -> PathBuf {
    epic_snapshot::folder(run).join("filed-gone")
}

/// Whether somebody took away `issue`, which a row has.
fn is_gone(run: &Run, issue: &str) -> Result<bool, String> {
    Ok((read_optional_file(&gone_in(run))?.lines()).any(|it| it == issue))
}

/// Note that somebody took away `issue`. Other commands write rows meanwhile, so none of
/// these is changed.
fn note_gone(run: &Run, issue: &str) -> Result<(), String> {
    if is_gone(run, issue)? {
        return Ok(());
    }
    let path = gone_in(run);
    (fs::OpenOptions::new().create(true).append(true).open(&path))
        .and_then(|mut file| file.write_all(format!("{issue}\n").as_bytes()))
        .map_err(|error| format!("{}: {error}", path.display()))
}

fn review(run: &Run, inventory: &Inventory) -> Result<Review, String> {
    let place = &inventory.place;
    place.check()?;
    let epic = run.epic();
    if place.subject != epic {
        return Err(format!("the claims are of {place}: nothing was filed"));
    }
    // No step has such a name.
    let of_epic = |name: &str, what: &'static str| -> Result<Review, String> {
        Ok(Review {
            name: format!("@{name}"),
            epic: progress::epic_in_review(run)?,
            rows: filed_in(run).join(rows_file(name)),
            by: By::Epic {
                what,
                epic: epic.clone(),
            },
        })
    };
    match &place.unit {
        Unit::Child { step } => {
            named_step(&run.table()?, step)?;
            if inventory.revisions.is_empty() {
                return Err("the round names no PR".to_owned());
            }
            Ok(Review {
                name: step.clone(),
                epic: epic.clone(),
                rows: filed_in(run).join(rows_file(&format!("step-{step}"))),
                by: By::Prs(inventory.revisions.iter().map(|it| it.of.clone()).collect()),
            })
        }
        Unit::Epic { cycle } => of_epic(&format!("cycle-{cycle}"), "the final review"),
        Unit::Repairs { cycle, check } => of_epic(
            &format!("repairs-{cycle}-{check}"),
            "a check of the repairs",
        ),
        Unit::Resolution { check } => of_epic(&format!("resolution-{check}"), "the resolution"),
        Unit::Closing { check } => of_epic(&format!("closing-{check}"), "the last check"),
    }
}

/// The file of rows of the review `name`. Two names may differ in the case of a
/// letter alone, and one may be longer than a file's.
fn rows_file(name: &str) -> String {
    let short: String = name.chars().take(40).collect();
    format!("{short}-{}.tsv", &Digest::of(name).as_str()[..12])
}

/// The older defects that a round sends to be filed.
pub struct Due<'a> {
    inventory: &'a Inventory,
    pub(in crate::implement_epic_commands) filings: Vec<Filing>,
    /// What its reviewers read and not everyone may be able to. `None` where nobody knows.
    pub(in crate::implement_epic_commands) read: Option<Vec<String>>,
}

impl Looked {
    fn is_of(&self, one: &Filing) -> bool {
        (self.round, &self.claim) == (one.older.round, &one.older.claim.id)
    }
}

impl<'a> Due<'a> {
    /// Whether `looked` is about one of these.
    #[must_use]
    pub fn has(&self, looked: &Looked) -> bool {
        self.filings.iter().any(|one| looked.is_of(one))
    }

    /// What `inventory` sends, and once it is `settled` also what a contest found to be
    /// older, with the earlier defects that its voices were shown.
    ///
    /// # Errors
    /// Claims not settled, a settlement of others, and an item that is
    /// an earlier defect which isn't among the known.
    pub fn of(
        inventory: &'a Inventory,
        settled: Option<(&Settlement, &[Earlier])>,
    ) -> Result<Self, String> {
        let mut filings = to_file(inventory)?;
        if let Some((settlement, known)) = settled {
            filings.extend(settled_to_file(settlement, inventory, known)?);
        }
        let read = None;
        Ok(Self {
            inventory,
            filings,
            read,
        })
    }
}

/// File each older defect that is `due`, once.
///
/// What is about security goes to no forge, and neither does what can't be told
/// to lie in one project: a line names it, and it stays in the review's own
/// record. Where an open issue may be the defect, nothing is filed and lines name
/// what the session agent has to look at. Where the review's own words may tell
/// what another project's people, the readers of something closed or another issue alone
/// may read, a line asks the session agent for its own. It runs this again with what it `looked` at.
///
/// # Errors
/// Another review's claims, before anything is filed, and a forge error; what was
/// filed before stays recorded.
pub async fn file_judged(
    forge: &dyn RunForge,
    run: &Run,
    due: &Due<'_>,
    looked: &[Looked],
) -> Verb {
    run.protocol()?;
    let review = review(run, due.inventory)?;
    let epic = run.epic();
    let mut projects = projects(&run.table()?, due.inventory, &epic);
    let of_several = projects.len() > 1;
    for read in due.read.iter().flatten().filter_map(|it| project_of(it)) {
        if !projects.iter().any(|it| it == read) {
            projects.push(read.to_owned());
        }
    }
    let mut there = BTreeMap::new();
    let mut lines = Vec::new();
    for one in &due.filings {
        if let Some(why) = kept_back(one) {
            lines.push(withheld(&one.older, why));
        }
        let Some(project) = one.project.as_ref().filter(|_| !one.private) else {
            continue;
        };
        if !there.contains_key(project) {
            // `None` where nobody knows any more what the reviewers read.
            let closed = match &due.read {
                Some(read) => Some(closed_to(forge, &epic, project, read).await),
                None => None,
            };
            let found = there_in(forge, run, project).await?;
            there.insert(project.clone(), (found, closed));
        }
        let looked = looked.iter().find(|it| it.is_of(one));
        let (found, closed) = &there[project];
        let why = if of_several {
            Some("the epic is of several projects")
        } else {
            let is_open = closed.as_ref().is_some_and(Vec::is_empty);
            (!is_open).then_some("the reviewers read what not everyone there may read")
        };
        let here = (project.as_str(), found);
        let audience = Audience {
            projects: &projects,
            closed: closed.as_deref().unwrap_or_default(),
        };
        lines.extend(file_one(forge, run, &review, (one, looked), here, (audience, why)).await?);
    }
    Ok(Outcome::ok(lines))
}

/// Why `one` goes to no forge, if it doesn't.
fn kept_back(one: &Filing) -> Option<&'static str> {
    if one.private {
        return Some(SECURITY);
    }
    one.project.is_none().then_some("not one project's alone")
}

/// The line of a filing that goes to no forge.
fn withheld(older: &Older, why: &str) -> String {
    let Older { round, claim, .. } = older;
    format!("private {round} {}: {why}, so not filed", claim.id)
}

/// Every project that the `epic`, its steps or the review's revisions are of.
fn projects(table: &StateTable, inventory: &Inventory, epic: &str) -> Vec<String> {
    let steps = (table.steps.iter()).flat_map(|step| step.issue.iter().chain(&step.mr));
    let all: BTreeSet<String> = steps
        .map(String::as_str)
        .chain([epic])
        .filter_map(|it| project_of(it).map(str::to_owned))
        .chain(inventory.revisions.iter().filter_map(project_read))
        .collect();
    all.into_iter().collect()
}

/// The issues of a project among which a filing may be.
struct There {
    /// The open ones, and those that this run's reviews recorded.
    issues: Vec<Issue>,
    /// Those recorded, each with the file and the round of its row.
    recorded: BTreeSet<(PathBuf, String, String)>,
}

async fn there_in(forge: &dyn RunForge, run: &Run, project: &str) -> Result<There, String> {
    let mut issues = (forge.open_issues(project).await).map_err(|why| why.to_string())?;
    let mut recorded = BTreeSet::new();
    for file in in_dir(&filed_in(run))? {
        for row in read_optional_file(&file)?.lines() {
            let mut parts = row.split('\t');
            let (Some(round), Some(issue)) = (parts.next(), parts.nth(1)) else {
                continue;
            };
            if project_of(issue) != Some(project) {
                continue;
            }
            if !issues.iter().any(|it| it.reference == issue) {
                match forge.read_issue(issue).await {
                    Ok(closed) => issues.push(closed),
                    // Who took it away decided about it, so it isn't made again.
                    Err(why)
                        if matches!(why.kind, FailureKind::NotFound | FailureKind::Elsewhere) =>
                    {
                        note_gone(run, issue)?;
                        continue;
                    }
                    Err(why) => return Err(format!("{issue}: {why}")),
                }
            }
            recorded.insert((file.clone(), round.to_owned(), issue.to_owned()));
        }
    }
    Ok(There { issues, recorded })
}

/// What lies in `dir`, which may not be there.
pub(in crate::implement_epic_commands) fn in_dir(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let fault = |why: std::io::Error| format!("{}: {why}", dir.display());
    match fs::read_dir(dir) {
        Ok(all) => all.map(|one| Ok(one.map_err(fault)?.path())).collect(),
        Err(why) if why.kind() == ErrorKind::NotFound => Ok(Vec::new()),
        Err(why) => Err(fault(why)),
    }
}

/// File `one` in `project`, where the issues `there` are, or tell the issue it
/// has or may have, and whether it needs other words and `why`. Those may name none of
/// the other projects, and nothing that not all of `audience` can read.
async fn file_one(
    forge: &dyn RunForge,
    run: &Run,
    review: &Review,
    (one, looked): (&Filing, Option<&Looked>),
    (project, there): (&str, &There),
    (audience, why): (Audience<'_>, Option<&str>),
) -> Result<Vec<String>, String> {
    let mut rows = read_optional_file(&review.rows)?;
    let (round, id) = (one.older.round, &one.older.claim.id);
    if let Some(issue) = row(&rows, &one.older) {
        if issue == PRIVATE {
            return Ok(vec![withheld(&one.older, SECURITY)]);
        }
        let is_gone = is_gone(run, issue)?;
        let word = if is_gone { "gone" } else { "kept" };
        return Ok(vec![format!("{word} {round} {id} {issue}")]);
    }
    let marker = one.older.marker((&review.epic, project), &review.name);
    if let Some(issue) = marked_issue(forge, &there.issues, &marker).await? {
        record_row(&review.rows, &mut rows, &one.older, &issue)?;
        return Ok(vec![format!("kept {round} {id} {issue}")]);
    }
    let words = looked.and_then(|it| it.words.as_ref());
    let own = words.map_or_else(|| Ok(one.clone()), |it| one.worded(it, audience))?;
    if own.private {
        record_row(&review.rows, &mut rows, &one.older, PRIVATE)?;
        return Ok(vec![withheld(&one.older, SECURITY)]);
    }
    let found = review.by.told(project);
    let (title, body) = issue(&own.older, &found, &marker)?;
    // An issue that was shown for the review's title may be told as the same.
    let (reported, _) = issue(&one.older, &found, &marker)?;
    let titles = [title.as_str(), &reported];
    let candidates = candidates(forge, run, review, (one, &titles, &marker), there).await?;
    let (seen, same) = looked.map_or((&[][..], None), |it| (it.at.as_slice(), it.same.as_ref()));
    if let Some(same) = same {
        if !candidates.iter().any(|it| it.reference == *same) {
            return Err(format!("{id}: {same} is none of the issues it may be"));
        }
        record_row(&review.rows, &mut rows, &one.older, same)?;
        return Ok(vec![format!("same {round} {id} {same}")]);
    }
    let mut lines = Vec::new();
    if !candidates.iter().all(|it| seen.contains(&it.reference)) {
        lines.push(format!(
            "look {round} {id}: not filed yet, `{title}` may be one of these"
        ));
        lines.extend(candidates.iter().map(|it| {
            let title: Vec<&str> = it.title.split_whitespace().collect();
            format!("maybe {round} {id} {} {}", it.reference, title.join(" "))
        }));
    }
    if let Some(why) = why.filter(|_| words.is_none()) {
        let mut line =
            format!("word {round} {id}: not filed yet, say it for {project} alone, since {why}");
        if audience.projects.len() > 1 {
            let tree = tree_name(project, "<branch>");
            let _ = write!(line, ". Evidence of its code is {tree}/<path>:<line>");
        }
        lines.push(line);
    }
    if !lines.is_empty() {
        return Ok(lines);
    }
    let labels = labels_for(FoundKind::Bug, &[]);
    let issue = (forge.create_issue(project, &title, &body, &labels).await)
        .map_err(|why| why.to_string())?;
    record_row(&review.rows, &mut rows, &one.older, &issue)?;
    let url = issue_url(forge, &issue).await;
    Ok(vec![format!("filed\t{issue}\t{url}")])
}

/// The issues `there` that may be the defect: those with one of its `titles`,
/// those that name a file it lies in, and every other that a review of this epic filed or
/// took for its defect. The judge of its own round told that round's apart.
async fn candidates<'a>(
    forge: &dyn RunForge,
    run: &Run,
    review: &Review,
    (one, titles, marker): (&Filing, &[&str], &str),
    there: &'a There,
) -> Result<Vec<&'a Issue>, String> {
    let account = forge.current_user().await.map_err(|why| why.to_string())?;
    let Older { round, claim, .. } = &one.older;
    // Those of the epic's lost reviews count too, and none of them is of this round.
    let epic = run.epic();
    let own_round = mark_of(marker, &epic)
        .and_then(|(own, review)| Some((own.strip_suffix(claim.id.as_str())?, review)));
    let round = round.to_string();
    let elsewhere: BTreeSet<&str> = (there.recorded.iter())
        .filter(|(file, of, _)| (file, of) != (&review.rows, &round))
        .map(|(.., issue)| issue.as_str())
        .collect();
    let may_be = |issue: &&Issue| {
        if elsewhere.contains(issue.reference.as_str()) {
            return true;
        }
        let marks =
            (issue.body.lines()).filter(|line| line.starts_with("<!-- implement-epic:sorted:"));
        let mut marks = marks.filter_map(|line| mark_of(line, &epic));
        if filed_by(issue, &account.login)
            && let Some((mark, of)) = marks.next()
        {
            return !own_round.is_some_and(|(own, review)| of == review && mark.starts_with(own));
        }
        titles.contains(&issue.title.as_str())
            || (one.files)
                .iter()
                .any(|it| issue.body.contains(it) || issue.title.contains(it))
    };
    Ok(there.issues.iter().filter(may_be).collect())
}
