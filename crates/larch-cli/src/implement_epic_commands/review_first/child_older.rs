//! What a child's review sends to be filed once it has ended (#9565, #9738): the older
//! defects that lie outside the step's work.
//!
//! It holds up no agreement. Where an open issue may be the defect, or the review's
//! words can't be published, the session's agent says so in a file, and the same
//! command goes on with that.

use super::child_panel::Round;
use crate::{
    implement_epic_commands::{
        OlderArgs, Outcome, Run, Verb,
        binding::with_forge,
        finding::judged::{Due, Looked, file_judged},
        read_file, read_optional_file,
        round_files::write_durable,
    },
    review_engine_commands::child_rounds::Child,
};
use larch_core::{
    implement_epic::sorting::record::Words,
    review_engine::{discussion::Sources, repairs::piece},
};
use std::path::Path;

/// What of it waits for the session's agent, in the step's directory.
const OLDER: &str = "older.md";

/// `file-older`: file what the review of a step sends to be filed, with what the
/// session's agent `looked` at.
///
/// # Errors
/// As [`filed`], and a file in another form.
pub fn file_older(args: &OlderArgs) -> Verb {
    let run = Run::open(&args.run)?;
    let looked = (args.looked.as_ref())
        .map(|file| parse(&read_file(file)?))
        .transpose()?
        .unwrap_or_default();
    filed(&run, &args.step, &looked).map(Outcome::ok)
}

/// File what is to be filed of the ended review of `step`, a line for each, and keep
/// the lines that wait for the session's agent in [`OLDER`].
///
/// # Errors
/// A record that can't be read, and a forge error. The same again repeats nothing.
pub fn filed(run: &Run, step: &str, looked: &[Looked]) -> Result<Vec<String>, String> {
    let round = Round::of(run, step)?;
    let child = Child::load(&round.dir, &round.place)?;
    let all: Vec<_> = (child.rounds().iter())
        .filter_map(|of| Some((of.claims.as_ref()?, of.settlement.as_ref())))
        .map(|(inventory, settled)| {
            let positions = |named: &_| child.given(named);
            let sources = Sources {
                inventory,
                positions: &positions,
            };
            Due::of(inventory, settled.map(|it| (it, &sources, &[][..])))
        })
        .collect::<Result<_, _>>()?;
    if let Some(one) = (looked.iter()).find(|it| !all.iter().any(|due| due.has(it))) {
        return Err(format!(
            "`## {} {}`: the review sends no such defect to be filed",
            one.round, one.claim
        ));
    }
    let mut lines = Vec::new();
    for due in &all {
        let own = with_forge(&run.epic(), async |forge, _| {
            file_judged(forge, run, due, looked).await
        })?;
        lines.extend(own.lines);
    }
    let waits = |line: &&String| {
        ["look ", "maybe ", "word "]
            .iter()
            .any(|it| line.starts_with(it))
    };
    let mut open = String::new();
    for line in lines.iter().filter(waits) {
        open.push_str(line);
        open.push('\n');
    }
    write_durable(&round.dir, OLDER, open.as_bytes(), None)?;
    Ok(lines)
}

/// Keep for the session's agent why the filing of the ended review failed.
///
/// # Errors
/// It can't be written.
pub(super) fn unfiled(dir: &Path, why: &str) -> Result<(), String> {
    write_durable(dir, OLDER, format!("failed {why}\n").as_bytes(), None)
}

/// What waits in the step's directory `dir` for the session's agent, a line each.
///
/// # Errors
/// It can't be read.
pub fn waiting(dir: &Path) -> Result<Vec<String>, String> {
    let text = read_optional_file(&dir.join(OLDER))?;
    Ok(text.lines().map(str::to_owned).collect())
}

/// Read the agent's answer: under `## <round> <claim>` the lines `at:` with the issues that it
/// read, `same:` with the one that is the defect, and, for other words, `title:`,
/// `failure:` and one or more `evidence:`.
fn parse(text: &str) -> Result<Vec<Looked>, String> {
    let mut all: Vec<Looked> = Vec::new();
    for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
        if let Some(name) = line.strip_prefix("## ") {
            let (round, claim) = (name.trim().split_once(' '))
                .and_then(|(round, claim)| Some((round.parse().ok()?, claim.trim())))
                .ok_or_else(|| format!("`{line}`: want `## <round> <claim>`"))?;
            if all
                .iter()
                .any(|it| (it.round, it.claim.as_str()) == (round, claim))
            {
                return Err(format!("`{line}` is there twice"));
            }
            all.push(Looked {
                round,
                claim: claim.to_owned(),
                at: Vec::new(),
                same: None,
                words: None,
            });
            continue;
        }
        let one = all.last_mut().ok_or("begin with `## <round> <claim>`")?;
        let (key, value) = (line.split_once(':'))
            .map(|(key, value)| (key, value.trim()))
            .filter(|(_, value)| !value.is_empty())
            .ok_or_else(|| format!("`{line}`: want `<key>: <value>`"))?;
        let words = |one: &mut Looked, set: &dyn Fn(&mut Words)| {
            set(one.words.get_or_insert_with(|| Words {
                title: String::new(),
                failure: String::new(),
                evidence: Vec::new(),
            }));
        };
        match key {
            "at" => one
                .at
                .extend(value.split(',').map(|it| it.trim().to_owned())),
            "same" | "title" | "failure"
                if match key {
                    "same" => one.same.is_some(),
                    "title" => one.words.as_ref().is_some_and(|it| !it.title.is_empty()),
                    _ => one.words.as_ref().is_some_and(|it| !it.failure.is_empty()),
                } =>
            {
                return Err(format!("`{line}`: `{key}` is there twice"));
            }
            "same" => {
                one.same = Some(value.to_owned());
            }
            "title" => words(one, &|it| value.clone_into(&mut it.title)),
            "failure" => words(one, &|it| value.clone_into(&mut it.failure)),
            "evidence" => {
                let shows = piece(value)
                    .ok_or_else(|| format!("`{value}`: want `<kind> <where>: <what it shows>`"))?;
                words(one, &|it| it.evidence.push(shows.clone()));
            }
            _ => {
                return Err(format!(
                    "`{key}`: want at, same, title, failure or evidence"
                ));
            }
        }
    }
    Ok(all)
}

#[cfg(test)]
mod older_tests {
    use super::*;

    #[test]
    fn the_agents_answer_is_read_or_refused() {
        let text = "## 1 B002\nat: a/app#4, a/app#9\nsame: a/app#4\n\n## 2 B002\nat: a/app#4\ntitle: The login is lost\nfailure: a second login drops the first\nevidence: code src/auth.rs:1: keep() takes one\n";
        let all = parse(text).expect("read");
        assert_eq!(
            (all[0].at.len(), all[0].same.as_deref()),
            (2, Some("a/app#4"))
        );
        let named: Vec<_> = all.iter().map(|it| (it.round, it.claim.as_str())).collect();
        assert_eq!(named, [(1, "B002"), (2, "B002")]);
        let words = all[1].words.as_ref().expect("words");
        assert_eq!(
            (words.title.as_str(), words.evidence.len()),
            ("The login is lost", 1)
        );
        for bad in [
            "at: a/app#4",
            "## B1\nat: a/app#4",
            "## 1 B1\nissue: 4",
            "## 1 B1\nat:",
            "## 1 B1\nevidence: x",
            "## 1 B1\nat: a/app#4\n## 1 B1\nat: a/app#5",
            "## 1 B1\nat: a/app#4, a/app#5\nsame: a/app#4\nsame: a/app#5",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }
}
