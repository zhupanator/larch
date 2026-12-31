//! What the session agent answers to the filings that wait for it (#9574, #9738).

use super::Looked;
use larch_core::{implement_epic::sorting::record::Words, review_engine::repairs::piece};

/// Read the agent's answer: under `## <round> <claim>` the lines `at:` with the issues that it
/// read, `same:` with the one that is the defect, and, for other words, `title:`,
/// `failure:` and one or more `evidence:`.
///
/// # Errors
/// Names the line that is in another form.
pub fn parse(text: &str) -> Result<Vec<Looked>, String> {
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
        let words_of = one.words.as_ref();
        let again = match key {
            "same" => one.same.is_some(),
            "title" => words_of.is_some_and(|it| !it.title.is_empty()),
            "failure" => words_of.is_some_and(|it| !it.failure.is_empty()),
            _ => false,
        };
        if again {
            return Err(format!("`{key}` is there twice under one heading"));
        }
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
mod looked_tests {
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
            "## 1 B1\nsame: a/app#4\nsame: a/app#5",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }
}
