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
        read_file,
        round_files::write_durable,
    },
    review_engine_commands::child_rounds::Child,
};
use larch_core::{
    implement_epic::sorting::record::Words,
    review_engine::{discussion::Sources, repairs::piece},
};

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
    let mut lines = Vec::new();
    for of in child.rounds() {
        let Some(inventory) = &of.claims else {
            continue;
        };
        let sources = Sources {
            inventory,
            positions: &|named| child.given(named),
        };
        let due = {
            let settled = of.settlement.as_ref();
            Due::of(inventory, settled.map(|it| (it, &sources, &[][..])))?
        };
        let own = with_forge(&run.epic(), async |forge, _| {
            file_judged(forge, run, &due, looked).await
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

/// Read the agent's answer: under `## <claim>` the lines `at:` with the issues that it
/// read, `same:` with the one that is the defect, and, for other words, `title:`,
/// `failure:` and one or more `evidence:`.
fn parse(text: &str) -> Result<Vec<Looked>, String> {
    let mut all: Vec<Looked> = Vec::new();
    for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
        if let Some(claim) = line.strip_prefix("## ") {
            all.push(Looked {
                claim: claim.trim().to_owned(),
                at: Vec::new(),
                same: None,
                words: None,
            });
            continue;
        }
        let one = all.last_mut().ok_or("begin with `## <claim>`")?;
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
        let text = "## B002\nat: a/app#4, a/app#9\nsame: a/app#4\n\n## B003\nat: a/app#4\ntitle: The login is lost\nfailure: a second login drops the first\nevidence: code src/auth.rs:1: keep() takes one\n";
        let all = parse(text).expect("read");
        assert_eq!(
            (all[0].at.len(), all[0].same.as_deref()),
            (2, Some("a/app#4"))
        );
        let words = all[1].words.as_ref().expect("words");
        assert_eq!(
            (words.title.as_str(), words.evidence.len()),
            ("The login is lost", 1)
        );
        for bad in [
            "at: a/app#4",
            "## B1\nissue: 4",
            "## B1\nat:",
            "## B1\nevidence: x",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }
}
