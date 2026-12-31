//! `file-older` (#9574): the older defects that the rounds and checks of an epic's
//! own review send to be filed. The session command files them once their round is
//! settled, and `finish` closes nothing before each has its issue, or stays private.

use super::{Due, Looked, PRIVATE, SECURITY, file_judged, kept_back, review};
use crate::{
    implement_epic_commands::{
        FileOlderArgs, Outcome, Run, Verb, binding::with_forge, epic_snapshot,
        finding::sorted::row, read_file, read_optional_file,
    },
    review_engine_commands::records::Records,
};
use larch_core::{
    implement_epic::{
        epic_snapshot::renamed,
        relocation::rename_project,
        sorting::record::{Filing, Words},
    },
    review_engine::{
        claims::Inventory,
        subject::{Evidence, EvidenceKind},
    },
};

/// What one round or check sends.
struct Sent {
    claims: Inventory,
    filings: Vec<Filing>,
}

/// Those of every settled round and check, by the names that the projects have now.
fn sent(run: &Run) -> Result<Vec<Sent>, String> {
    epic_snapshot::with_records(run, |records: &Records<'_>| {
        let mut all = Vec::new();
        for before in records.every()? {
            let mut filings = before.settled(|settlement, sources, known| {
                Ok(Due::of(&before.claims, Some((settlement, sources, known)))?.filings)
            })?;
            for project in filings.iter_mut().filter_map(|it| it.project.as_mut()) {
                for (from, to) in before.moves {
                    *project = rename_project(project, from, to);
                }
            }
            all.push(Sent {
                claims: renamed(&before.claims, before.moves)?,
                filings,
            });
        }
        all.retain(|it| !it.filings.is_empty());
        Ok(all)
    })
}

/// The filings that have no outcome yet, each as `<review> <round> <claim>`. What stays
/// private, and what lies in no one project, has none to get.
///
/// # Errors
/// Records that can't be read.
pub(in crate::implement_epic_commands) fn open(run: &Run) -> Result<Vec<String>, String> {
    let mut all = Vec::new();
    for Sent { claims, filings } in sent(run)? {
        let review = review(run, &claims)?;
        let rows = read_optional_file(&review.rows)?;
        let due = filings
            .iter()
            .filter(|it| !it.private && it.project.is_some());
        let due = due.filter(|it| row(&rows, &it.older).is_none());
        all.extend(
            due.map(|it| format!("{} {} {}", review.name, it.older.round, it.older.claim.id)),
        );
    }
    Ok(all)
}

/// The filings that go to no forge, each with its title and why.
///
/// # Errors
/// As [`open`].
pub(in crate::implement_epic_commands) fn withheld(run: &Run) -> Result<Vec<String>, String> {
    let mut all = Vec::new();
    for Sent { claims, filings } in sent(run)? {
        let rows = read_optional_file(&review(run, &claims)?.rows)?;
        all.extend(filings.iter().filter_map(|it| {
            let private = row(&rows, &it.older).is_some_and(|issue| issue == PRIVATE);
            let why = if private { SECURITY } else { kept_back(it)? };
            Some(format!("{} ({why})", it.older.claim.title))
        }));
    }
    Ok(all)
}

/// The words in `text`: `title: …`, `failure: …`, and a line
/// `evidence: <reference> <what it shows>` for each piece.
fn words(text: &str) -> Result<Words, String> {
    let (mut title, mut failure, mut evidence) = (None, None, Vec::new());
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        let (key, said) = line.split_once(": ").unwrap_or((line, ""));
        let said = said.trim();
        match key {
            "title" if title.is_none() => title = Some(said.to_owned()),
            "failure" if failure.is_none() => failure = Some(said.to_owned()),
            "evidence" => {
                let (reference, shows) = said.split_once(' ').unwrap_or((said, ""));
                evidence.push(Evidence {
                    kind: EvidenceKind::Code,
                    reference: reference.to_owned(),
                    shows: shows.to_owned(),
                });
            }
            _ => {
                return Err(format!(
                    "`{key}` is no `title:`, `failure:` or `evidence:` line"
                ));
            }
        }
    }
    Ok(Words {
        title: title.ok_or("the words have no `title:` line")?,
        failure: failure.ok_or("the words have no `failure:` line")?,
        evidence,
    })
}

/// File what is due, once, and print what the session agent has to look at.
pub fn file_older(args: &FileOlderArgs) -> Verb {
    let run = Run::open(&args.run)?;
    let looked = match &args.claim {
        None => Vec::new(),
        Some(claim) => {
            let text = args.words.as_deref().map(read_file).transpose()?;
            vec![Looked {
                claim: claim.clone(),
                at: args.at.clone(),
                same: args.same.clone(),
                words: text.map(|text| words(&text)).transpose()?,
            }]
        }
    };
    let all = sent(&run)?;
    let mut lines = Vec::new();
    let mut found = false;
    with_forge(&run.epic(), async |forge, _| {
        for Sent { claims, filings } in &all {
            let name = review(&run, claims)?.name;
            let own = args.of.as_ref() == Some(&name) && args.round == Some(claims.place.round);
            found |= own;
            let due = Due {
                inventory: claims,
                filings: filings.clone(),
            };
            // An answer is for the one review that it names.
            let looked = if own { &looked[..] } else { &[] };
            let done = file_judged(forge, &run, &due, looked).await?.lines;
            lines.extend(done.into_iter().map(|line| format!("{name} {line}")));
        }
        Ok::<_, String>(())
    })?;
    if let Some(of) = args.of.as_ref().filter(|_| !found) {
        return Err(format!("no such round of {of} sent anything to be filed"));
    }
    Ok(Outcome::ok(lines))
}
