//! The stored answers of `git` to the whole runs of `/implement-epic`: the text
//! that `store-git` makes of collected ones, and how two of them differ. The
//! file's lines are described at its reader, `whole_run/stored_answers.rs` of
//! `larch-cli`.

use std::collections::BTreeMap;

use serde_json::Value;

/// Each line of `text` by its name: the key of an answer, or the path of an
/// object. One of two lines with the same name stands for both: `git`
/// compresses an object in more than one way.
fn by_name(text: &str) -> BTreeMap<&str, &str> {
    text.lines()
        .filter_map(|line| line.split_once(' '))
        .rev()
        .collect()
}

/// The file to store for the `collected` lines.
///
/// # Errors
/// Names an answer that `git` gave in two ways to the same request.
pub fn settled_answers(collected: &str) -> Result<String, String> {
    let kept = by_name(collected);
    for line in collected.lines() {
        if let Some((name, answer)) = line.split_once(' ')
            && is_answer(answer)
            && kept[name] != answer
        {
            return Err(format!(
                "two answers to one request:\n{answer}\n{}",
                kept[name]
            ));
        }
    }
    let mut lines: Vec<String> = kept
        .into_iter()
        .map(|(name, value)| format!("{name} {value}\n"))
        .collect();
    lines.sort_unstable();
    Ok(lines.concat())
}

fn is_answer(value: &str) -> bool {
    value.starts_with('{')
}

/// A line for each answer that only one of the two has, or both, but otherwise.
///
/// The bytes of an object and the name
/// of a pack depend on the version of `git` alone, so they don't count.
#[must_use]
pub fn answer_differences(stored: &str, new: &str) -> Vec<String> {
    let (stored, mut new) = (by_name(stored), by_name(new));
    let mut lines = Vec::new();
    for (name, answer) in &stored {
        let now = new.remove(name);
        if !is_answer(answer) {
            continue;
        }
        match now {
            None => lines.push(format!("no scenario asks now: {}", asked(answer))),
            Some(now) if version_free(now) != version_free(answer) => lines.push(format!(
                "another answer: {}\n  stored {answer}\n  now    {now}",
                asked(answer)
            )),
            Some(_) => {}
        }
    }
    let unknown = new.values().filter(|answer| is_answer(answer));
    lines.extend(unknown.map(|answer| format!("not stored: {}", asked(answer))));
    lines
}

/// The command line that `answer` is to.
fn asked(answer: &str) -> String {
    let words = serde_json::from_str::<Value>(answer).ok();
    let words = words.as_ref().and_then(|answer| answer["git"].as_array());
    let words = words.into_iter().flatten().filter_map(Value::as_str);
    std::iter::once("git")
        .chain(words)
        .collect::<Vec<_>>()
        .join(" ")
}

/// `answer` with one name for every pack.
fn version_free(answer: &str) -> String {
    let mut parts = answer.split("objects/pack/pack-");
    let mut text = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        text.push_str("objects/pack/pack");
        text.push_str(part.trim_start_matches(|digit: char| digit.is_ascii_hexdigit()));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::{answer_differences, settled_answers};

    fn answer(command: &str, code: u8, pack: &str) -> String {
        format!(
            r#"{{"changes":[{{"written":{{"objects/pack/pack-{pack}.idx":[292]}}}}],"code":{code},"git":["{command}"]}}"#
        )
    }

    #[test]
    fn collected_lines_are_kept_once_and_sorted() {
        let (one, two) = (answer("fetch", 0, "1a"), answer("push", 0, "1a"));
        let collected = format!("bb {two}\naa/01 78\naa {one}\naa/01 79\nbb {two}\n");
        let settled = format!("aa {one}\naa/01 78\nbb {two}\n");
        assert_eq!(settled_answers(&collected), Ok(settled));
    }

    #[test]
    fn two_answers_to_one_request_are_refused() {
        let (one, two) = (answer("fetch", 0, "1a"), answer("fetch", 1, "1a"));
        let refused = settled_answers(&format!("aa {one}\naa {two}\n")).expect_err("refused");
        assert!(
            refused.starts_with("two answers to one request"),
            "{refused}"
        );
    }

    #[test]
    fn a_missing_a_changed_and_an_unused_answer_differ() {
        let [fetch, push, clone] =
            ["fetch", "push", "clone"].map(|command| answer(command, 0, "1a"));
        let stored = format!("aa {fetch}\naa/01 78\nbb {push}\n");
        assert_eq!(answer_differences(&stored, &stored), Vec::<String>::new());
        let new = format!("aa {}\ncc {clone}\n", answer("fetch", 1, "1a"));
        let lines = answer_differences(&stored, &new);
        assert_eq!(lines.len(), 3, "{lines:?}");
        assert!(lines[0].starts_with("another answer: git fetch\n"));
        assert_eq!(lines[1], "no scenario asks now: git push");
        assert_eq!(lines[2], "not stored: git clone");
    }

    #[test]
    fn another_version_of_git_may_pack_and_compress_otherwise() {
        let stored = format!("aa {}\naa/01 78\n", answer("clone", 0, "1a"));
        let new = format!("aa {}\naa/01 79\n", answer("clone", 0, "2b"));
        assert_eq!(answer_differences(&stored, &new), Vec::<String>::new());
    }
}
