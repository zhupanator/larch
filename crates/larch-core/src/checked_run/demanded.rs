//! The checks of other programs (#10535): which words may be started because the
//! repository's own instructions demand them.
//!
//! Permission to call `checks run` must not become permission to start anything.
//! So the words count only as the accepted instructions write them: a whole code
//! span or a whole line, never a part of one, and nothing that needs a shell.

use super::{CheckCommand, CheckProgram, command::inside};
use crate::issue::inline_code_spans;

/// Programs that run a command line given to them.
const SHELLS: [&str; 17] = [
    "sh",
    "bash",
    "zsh",
    "dash",
    "ash",
    "ksh",
    "mksh",
    "fish",
    "csh",
    "tcsh",
    "busybox",
    "pwsh",
    "powershell",
    "cmd",
    "rbash",
    "nu",
    "xonsh",
];
/// Programs that run another one with other rights.
const RAISERS: [&str; 7] = ["sudo", "doas", "su", "pkexec", "runuser", "run0", "gosu"];

/// Whether larch may start `words` at all once a rule demands them.
///
/// `at_top` says whether at the top of the checkout. A runner such as `uv run` or `timeout` is a
/// program like any other: what it runs, a shell too, is as much the rule's own as
/// the target of `make`.
///
/// # Errors
/// Why it never starts them.
pub fn startable(words: &[String], at_top: bool) -> Result<(), String> {
    let program = words.first().map_or("", String::as_str);
    if program == "env" {
        let named = words[1..].iter().take_while(|word| assigns(word)).count();
        let rest = &words[1 + named..];
        // Alone it would print every variable.
        if named == 0
            || rest
                .first()
                .is_none_or(|word| word.starts_with('-') || word == "env")
        {
            return Err("env takes `NAME=value` and then the check's own words".to_owned());
        }
        // The known programs keep their rules behind it.
        return if CheckProgram::is_known(&rest[0]) {
            CheckCommand::parse_in(rest, at_top).map(|_| ())
        } else {
            startable(rest, at_top)
        };
    }
    if program.contains(char::is_whitespace) {
        return Err(format!(
            "`{program}` is a shell string; give the check's words one by one"
        ));
    }
    if program == "cd" {
        return Err(
            "`cd` is a shell's: name the directory as the entry's `directory`, and as `words` what stands behind `&&`"
                .to_owned(),
        );
    }
    if CheckProgram::is_known(program) {
        return Err(format!(
            "{program}: a rule adds no argument to those it takes"
        ));
    }
    if assigns(program) {
        return Err(format!(
            "`{program}` is a variable: put `env` before it as a word of its own"
        ));
    }
    if !inside(program) {
        return Err(format!(
            "`{program}` is neither a program's name nor a path inside the checkout"
        ));
    }
    // A file system may take `BASH` for `bash`.
    let name = (program.rsplit('/').next().unwrap_or(program)).to_ascii_lowercase();
    // `bash5` and `zsh-5.9` are shells with their version.
    let plain = name.trim_end_matches(|c: char| c.is_ascii_digit() || ".-".contains(c));
    if SHELLS.contains(&plain) {
        return Err(format!("`{program}` is a shell"));
    }
    if RAISERS.contains(&name.as_str()) {
        return Err(format!("`{program}` runs a command with other rights"));
    }
    Ok(())
}

/// Whether a shell would take `word` before a command as a variable for it.
fn assigns(word: &str) -> bool {
    word.find('=').is_some_and(|end| {
        let name = &word[..end];
        name.starts_with(|first: char| first.is_ascii_alphabetic() || first == '_')
            && (name.bytes()).all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    })
}

/// The file and the line that `rule`, as in `AGENTS.md:27`, names.
///
/// # Errors
/// When it names none.
pub fn rule_place(rule: &str) -> Result<(&str, usize), String> {
    rule.rsplit_once(':')
        .and_then(|(file, line)| Some((file, line.parse().ok().filter(|line| *line > 0)?)))
        .filter(|(file, _)| !file.is_empty())
        .ok_or_else(|| format!("its rule `{rule}` is no place such as AGENTS.md:27"))
}

/// Whether `line` holds `words` as a command of its own for `directory` of the
/// checkout: in a code span that holds nothing else, or as the whole line, behind
/// a prompt perhaps. `cd <directory> &&` before it names the directory.
///
/// # Errors
/// Why it doesn't, with the directory that it names instead.
pub(super) fn holds(line: &str, words: &[String], directory: &str) -> Result<(), String> {
    let line = line.trim();
    let whole = line.strip_prefix("$ ").unwrap_or(line);
    let mut elsewhere = None;
    for text in inline_code_spans(line)
        .into_iter()
        .map(|span| line[span].trim_matches('`').trim())
        .chain([whole])
    {
        let (place, text) = match text
            .strip_prefix("cd ")
            .and_then(|rest| rest.split_once("&&"))
        {
            Some((place, text)) => match plain_words(place).as_deref() {
                Some([place]) => (Some(git_form(place).to_owned()), text),
                _ => continue,
            },
            None => (None, text),
        };
        let mut found = plain_words(text).unwrap_or_default();
        if found.first().is_some_and(|first| assigns(first)) {
            found.insert(0, "env".to_owned());
        }
        if found.is_empty() || found != words {
            continue;
        }
        match place {
            Some(place) if place != git_form(directory) => elsewhere = Some(place),
            _ => return Ok(()),
        }
    }
    Err(elsewhere.map_or_else(
        || "the words don't stand there as a command of their own, alone in a code span or on the line, that needs no shell".to_owned(),
        |place| format!("the rule runs it in another directory: give the entry `\"directory\": \"{place}\"`, and `checks run` the same one"),
    ))
}

/// Whether `line` lets `words` in `directory` be left to the CI check `check`: it names
/// both, each in a code span of its own.
///
/// # Errors
/// Which one it doesn't name.
pub fn leaves_to_ci(
    line: &str,
    words: &[String],
    directory: &str,
    check: &str,
) -> Result<(), String> {
    holds(line, words, directory)?;
    let spans = inline_code_spans(line);
    let named = (spans.into_iter())
        .filter(|span| line[span.clone()].trim_matches('`').trim() == check)
        .count();
    // One that is called as the command is needs a span beside the command's.
    let own = plain_words(check).is_some_and(|found| found == words);
    if named > usize::from(own) {
        Ok(())
    } else {
        Err(format!(
            "it doesn't name the CI check `{check}` in a code span of its own"
        ))
    }
}

/// A directory's name without what a shell allows around it.
fn git_form(directory: &str) -> &str {
    let directory = directory.strip_prefix("./").unwrap_or(directory);
    let directory = directory.trim_end_matches('/');
    if directory == "." { "" } else { directory }
}

/// The words that a shell would start `text` with, or `None` when it would do
/// more than split and unquote it. A comment ends the words.
fn plain_words(text: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut quote = None;
    for c in text.chars() {
        match quote {
            Some(open) if c == open => quote = None,
            Some('"') if "$`\\".contains(c) => return None,
            None if c.is_whitespace() => words.extend(word.take()),
            None if c == '#' && word.is_none() => break,
            None if c == '\'' || c == '"' => {
                quote = Some(c);
                word.get_or_insert_default();
            }
            None if "$`\\|&;<>()*?[]{}!".contains(c) || (c == '~' && word.is_none()) => {
                return None;
            }
            Some(_) | None => word.get_or_insert_default().push(c),
        }
    }
    words.extend(word);
    quote.is_none().then_some(words)
}

#[cfg(test)]
mod demanded_tests {
    use super::*;

    fn words(text: &str) -> Vec<String> {
        text.split(' ').map(str::to_owned).collect()
    }

    #[test]
    fn a_line_holds_a_command_only_as_a_whole_span_or_a_whole_line() {
        for (line, asked) in [
            ("Before each push run `npm test`.", "npm test"),
            ("- `ruff check .`, then ``pytest``", "pytest"),
            ("| tests | `go test ./...` |", "go test ./..."),
            ("    $ go test ./...   # all of them", "go test ./..."),
            ("pytest", "pytest"),
            ("`CI=1 npm test`", "env CI=1 npm test"),
            ("`env CI=1 npm test`", "env CI=1 npm test"),
            ("`cd . && pytest`", "pytest"),
        ] {
            assert_eq!(holds(line, &words(asked), ""), Ok(()), "{line}");
        }
        let quoted = ["pytest", "-m", "not (slow or live)"].map(str::to_owned);
        assert_eq!(
            holds("`pytest -m \"not (slow or live)\"`", &quoted, ""),
            Ok(())
        );
        assert!(holds("`pytest -m \"$MARKS\"`", &words("pytest -m $MARKS"), "").is_err());
        for (line, asked) in [
            // A part of a sentence, of a span or of a longer command.
            ("Never run rm -rf build here.", "rm -rf build"),
            ("Run npm test before each push.", "npm test"),
            ("`cd api && rm -rf build`", "rm -rf build"),
            ("`npm test -- --watch`", "npm test"),
            ("`npm test`", "npm test -- --watch"),
            ("`npm` and `test`", "npm test"),
            // What only a shell would make of it.
            ("`pytest tests/*.py`", "pytest tests/*.py"),
            ("`npm test | tee log`", "npm test | tee log"),
            ("`pytest $ARGS`", "pytest $ARGS"),
            ("`pytest ~/x`", "pytest ~/x"),
            ("`pytest 'open`", "pytest 'open"),
            ("# npm test", "npm test"),
            ("", "npm test"),
        ] {
            assert!(holds(line, &words(asked), "").is_err(), "{line}");
        }
    }

    #[test]
    fn a_rule_with_a_directory_tells_how_to_write_the_entry() {
        let line = "Run `cd ./api/ && uv run pytest` first.";
        let asked = words("uv run pytest");
        assert_eq!(holds(line, &asked, "api"), Ok(()));
        for other in ["", "web"] {
            let error = holds(line, &asked, other).expect_err("another place");
            assert!(error.contains(r#"`"directory": "api"`"#), "{error}");
        }
        assert!(holds("`cd $X && pytest`", &words("pytest"), "").is_err());
        assert!(holds("`cd api && pytest; ls`", &words("pytest"), "api").is_err());
    }

    #[test]
    fn no_rule_makes_a_shell_or_a_place_outside_startable() {
        for fine in [
            "pytest -q",
            "./gradlew test",
            ".venv/bin/python -m pytest",
            "uv run pytest",
            "npx jest",
            "bundle exec rspec",
            "env CI=1 X= npm test",
            "env CI=1 make test",
            "timeout 60 npm test",
            "pytest -k bash",
        ] {
            assert_eq!(startable(&words(fine), true), Ok(()), "{fine}");
        }
        for (asked, why) in [
            ("bash test.sh", "is a shell"),
            ("tools/BASH -c x", "is a shell"),
            ("/bin/sh -c x", "inside the checkout"),
            ("../run", "inside the checkout"),
            ("a/../../run", "inside the checkout"),
            ("-x", "inside the checkout"),
            ("env", "env takes"),
            ("env CI=1", "env takes"),
            ("env -S sh", "env takes"),
            ("env npm test", "env takes"),
            ("env CI=1 -i npm test", "env takes"),
            ("env CI=1 bash test.sh", "is a shell"),
            ("env CI=1 sudo npm test", "other rights"),
            ("env CI=1 make -C x", "make: "),
            ("sudo npm test", "other rights"),
            ("rbash test.sh", "is a shell"),
            ("bash5 test.sh", "is a shell"),
            ("cmd /c x", "is a shell"),
            ("env CI=1 xonsh test.xsh", "is a shell"),
            ("run0 npm test", "other rights"),
            ("gosu ci npm test", "other rights"),
            ("doas npm test", "other rights"),
            ("env CI=1 pkexec npm test", "other rights"),
            ("runuser -u ci npm test", "other rights"),
            ("CI=1 npm test", "put `env` before it"),
            ("cd api && pytest", "`directory`"),
            ("make test X=1", "adds no argument"),
            ("Make test X=1", "adds no argument"),
            ("env CI=1 MAKE -C x", "no supported check"),
        ] {
            let error = startable(&words(asked), true).expect_err(asked);
            assert!(error.contains(why), "{asked}: {error}");
        }
        // `make` keeps to the top, also behind `env`.
        assert!(startable(&words("env CI=1 make test"), false).is_err());
        assert_eq!(startable(&words("env CI=1 npm test"), false), Ok(()));
        assert!(startable(&["npm test".to_owned()], true).is_err());
        assert!(startable(&[], true).is_err());
    }

    #[test]
    fn a_rule_names_a_file_and_a_line() {
        assert_eq!(rule_place("docs/dev.md:12"), Ok(("docs/dev.md", 12)));
        for rule in ["AGENTS.md", "AGENTS.md:0", "AGENTS.md:x", ":3", ""] {
            assert!(rule_place(rule).is_err(), "{rule}");
        }
    }
}
