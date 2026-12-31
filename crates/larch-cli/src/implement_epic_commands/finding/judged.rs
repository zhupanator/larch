//! What protocol 3's review sends to be filed (#9553, #9565): older defects
//! outside the required work, which its judge or its discussion found.
//!
//! Each becomes one ordinary issue of its project. It is no step and no child of
//! the epic, it has no score and nobody repairs it here. Several children, a
//! later round and the epic's final review may find the same one in other words,
//! and others may have filed it before. So a filing that some open issue may be
//! waits until the session agent has looked at that issue.

use super::{
    filed_by, issue_url, marked_issue,
    sorted::{ROWS_FILE, issue, record_row, row},
};
use crate::implement_epic_commands::{Outcome, Run, Verb, named_step, read_optional_file};
use larch_core::{
    implement_epic::{
        forge::{Issue, RunForge},
        found::{FoundKind, labels_for},
        sorting::record::{Filing, Older, settled_to_file, to_file},
        table::project_of,
    },
    review_engine::{claims::Inventory, discussion::Sources, settled::Settlement, subject::Unit},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::ErrorKind,
    path::PathBuf,
};

/// What the session agent says of a filing that may be there already.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Looked {
    /// The claim, as the command named it.
    pub claim: String,
    /// The issues that it read.
    pub at: Vec<String>,
    /// The one of them that is this defect.
    pub same: Option<String>,
}

/// Whose review it is, where its rows are kept and what an issue says of it.
struct Review {
    name: String,
    rows: PathBuf,
    found: String,
}

fn review(run: &Run, inventory: &Inventory) -> Result<Review, String> {
    let place = &inventory.place;
    let epic = run.epic();
    if place.subject != epic {
        return Err(format!("the claims are of {place}: nothing was filed"));
    }
    match &place.unit {
        Unit::Child { step } => {
            named_step(&run.table()?, step)?;
            let pr = &(inventory.revisions.first())
                .ok_or("the round names no PR")?
                .of;
            Ok(Review {
                name: step.clone(),
                rows: run.step_dir(step)?.join(ROWS_FILE),
                found: format!(
                    "Found while {pr} was reviewed: older than that change, so not repaired there. The review says:"
                ),
            })
        }
        // No step has such a name.
        Unit::Epic { cycle } => Ok(Review {
            name: format!("@cycle-{cycle}"),
            rows: run.dir.join(format!("sorted-cycle-{cycle}.tsv")),
            found: format!(
                "Found in the final review of {epic}: older than that epic, so not repaired in it. The review says:"
            ),
        }),
        Unit::Repairs { .. } | Unit::Resolution { .. } | Unit::Closing { .. } => {
            Err(format!("nothing is filed for {place}"))
        }
    }
}

/// The older defects that a round sends to be filed.
pub struct Due<'a> {
    inventory: &'a Inventory,
    filings: Vec<Filing>,
}

#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "protocol 3's one command, #9738, is its first caller"
    )
)]
impl<'a> Due<'a> {
    /// What the judge of `inventory` sent, and once it is `settled` also what the
    /// settlement released or found.
    ///
    /// # Errors
    /// Claims not sorted to the end, and a settlement of others.
    pub fn of(
        inventory: &'a Inventory,
        settled: Option<(&Settlement, &Sources<'_>)>,
    ) -> Result<Self, String> {
        let own = match settled {
            Some((settlement, sources)) if sources.inventory == inventory => {
                settled_to_file(settlement, sources)?
            }
            Some(_) => return Err("the settlement is of other claims".to_owned()),
            None => Vec::new(),
        };
        let released = settled.map(|(settlement, _)| settlement.released());
        let mut filings = to_file(inventory, released.as_deref())?;
        filings.extend(own);
        Ok(Self { inventory, filings })
    }
}

/// File each older defect that is `due`, once.
///
/// What is about security goes to no forge, and neither does what can't be told
/// in one project alone: a line names it, and it stays in the review's own
/// record. Where an open issue may be the defect, nothing is filed and lines name
/// what the session agent has to look at. It runs this again with what it
/// `looked` at.
///
/// # Errors
/// Another review's claims, before anything is filed, and a forge error; what was
/// filed before stays recorded.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "protocol 3's one command, #9738, is its first caller"
    )
)]
pub async fn file_judged(
    forge: &dyn RunForge,
    run: &Run,
    due: &Due<'_>,
    looked: &[Looked],
) -> Verb {
    run.protocol()?;
    let review = review(run, due.inventory)?;
    let mut there = BTreeMap::new();
    let mut lines = Vec::new();
    for one in &due.filings {
        let (round, id) = (one.older.round, &one.older.claim.id);
        let Filing {
            private: false,
            project: Some(project),
            older,
            files,
        } = one
        else {
            let why = if one.private {
                "about security"
            } else {
                "not one project's alone"
            };
            lines.push(format!("private {round} {id}: {why}, so not filed"));
            continue;
        };
        if !there.contains_key(project) {
            there.insert(project.clone(), issues(forge, run, project).await?);
        }
        let looked = looked.iter().find(|it| it.claim == *id);
        lines.extend(
            file_one(
                forge,
                run,
                &review,
                (older, files),
                (project, &there[project]),
                looked,
            )
            .await?,
        );
    }
    Ok(Outcome::ok(lines))
}

/// The open issues of `project`, and the closed ones that this run filed or found
/// there.
async fn issues(forge: &dyn RunForge, run: &Run, project: &str) -> Result<Vec<Issue>, String> {
    let mut all = (forge.open_issues(project).await).map_err(|why| why.to_string())?;
    let mut rows = String::new();
    for dir in [run.dir.clone(), run.dir.join("steps")] {
        let names = match fs::read_dir(&dir) {
            Ok(names) => names,
            Err(why) if why.kind() == ErrorKind::NotFound => continue,
            Err(why) => return Err(format!("{}: {why}", dir.display())),
        };
        for name in names {
            let path = name.map_err(|why| why.to_string())?.path();
            let cycle = (path.file_name().and_then(|it| it.to_str()))
                .is_some_and(|it| it.starts_with("sorted-cycle-"));
            let file = if cycle { path } else { path.join(ROWS_FILE) };
            if file.is_file() {
                rows.push_str(&read_optional_file(&file)?);
                rows.push('\n');
            }
        }
    }
    let own = (rows.lines()).filter_map(|row| row.split('\t').nth(2));
    for issue in own.filter(|it| project_of(it) == Some(project)) {
        if !all.iter().any(|it| it.reference == issue) {
            let closed = forge.read_issue(issue).await;
            all.push(closed.map_err(|why| format!("{issue}: {why}"))?);
        }
    }
    Ok(all)
}

/// File `older`, which lies in `files`, in `project`, where the issues `there`
/// are, or tell the issue it has or may have.
async fn file_one(
    forge: &dyn RunForge,
    run: &Run,
    review: &Review,
    (older, files): (&Older, &BTreeSet<String>),
    (project, there): (&str, &[Issue]),
    looked: Option<&Looked>,
) -> Result<Vec<String>, String> {
    let mut rows = read_optional_file(&review.rows)?;
    let (round, id) = (older.round, &older.claim.id);
    if let Some(issue) = row(&rows, older) {
        return Ok(vec![format!("kept {round} {id} {issue}")]);
    }
    let marker = older.marker(&run.epic(), &review.name);
    if let Some(issue) = marked_issue(forge, there, &marker).await? {
        record_row(&review.rows, &mut rows, older, &issue)?;
        return Ok(vec![format!("kept {round} {id} {issue}")]);
    }
    let (title, body) = issue(older, &review.found, &marker)?;
    let candidates = candidates(forge, run, (older, files, &title, &marker), there).await?;
    let (seen, same) = looked.map_or((&[][..], None), |it| (it.at.as_slice(), it.same.as_ref()));
    if let Some(same) = same {
        if !candidates.iter().any(|it| it.reference == *same) {
            return Err(format!("{id}: {same} is none of the issues it may be"));
        }
        record_row(&review.rows, &mut rows, older, same)?;
        return Ok(vec![format!("same {round} {id} {same}")]);
    }
    if !candidates.iter().all(|it| seen.contains(&it.reference)) {
        let mut lines = vec![format!(
            "look {round} {id}: not filed yet, `{title}` may be one of these"
        )];
        lines.extend(candidates.iter().map(|it| {
            let title: Vec<&str> = it.title.split_whitespace().collect();
            format!("maybe {round} {id} {} {}", it.reference, title.join(" "))
        }));
        return Ok(lines);
    }
    let labels = labels_for(FoundKind::Bug, &[]);
    let issue = (forge.create_issue(project, &title, &body, &labels).await)
        .map_err(|why| why.to_string())?;
    record_row(&review.rows, &mut rows, older, &issue)?;
    let url = issue_url(forge, &issue).await;
    Ok(vec![format!("filed\t{issue}\t{url}")])
}

/// The issues `there` that may be the defect: those with its title, those that
/// name a file it lies in, and every other that a review of this epic filed. The
/// judge of its own round told that round's apart.
async fn candidates<'a>(
    forge: &dyn RunForge,
    run: &Run,
    (older, files, title, marker): (&Older, &BTreeSet<String>, &str, &str),
    there: &'a [Issue],
) -> Result<Vec<&'a Issue>, String> {
    let account = forge.current_user().await.map_err(|why| why.to_string())?;
    let own_round = marker.strip_suffix(&format!(" {} in {} -->", older.claim.id, run.epic()));
    let of_epic = format!(" in {} -->", run.epic());
    let may_be = |issue: &&Issue| {
        let mut marks = (issue.body.lines()).filter(|line| {
            line.starts_with("<!-- implement-epic:sorted:") && line.ends_with(&of_epic)
        });
        if filed_by(issue, &account.login)
            && let Some(mark) = marks.next()
        {
            return !own_round.is_some_and(|own| mark.starts_with(&format!("{own} ")));
        }
        issue.title == title
            || files
                .iter()
                .any(|it| issue.body.contains(it) || issue.title.contains(it))
    };
    Ok(there.iter().filter(may_be).collect())
}
