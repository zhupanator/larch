//! What the scripted host and owner take from the lines and the texts that they are
//! shown. Nothing here knows what a missing one would have said: it is refused.
#[cfg(test)]
pub(in super::super) mod shown_tests {
    use super::super::{
        super::words,
        whole_epic_tests::{Plot, Whole},
    };
    use larch_core::implement_epic::{
        brief::prompted_brief, forge::ForgeKind, grand_driver::ASSIGNED,
    };
    use regex::Regex;
    use std::{
        fs,
        panic::{AssertUnwindSafe, catch_unwind},
        path::Path,
    };

    /// The value of `label`, which one line has.
    pub fn one<'a>(lines: &'a [String], label: &str) -> Result<&'a str, String> {
        let mut found = lines.iter().filter_map(|it| it.strip_prefix(label));
        match (found.next(), found.next()) {
            (Some(value), None) if !value.trim().is_empty() => Ok(value),
            _ => Err(format!("not one `{label}` in {lines:?}")),
        }
    }

    /// Whom protocol 3 gives a step to.
    const OWNER: [&str; 3] = ["larch:epic-child-owner", "opus", "medium"];

    /// The arguments of the host's Agent call for `key`, a step or a cycle: what the
    /// agent is described as, and the brief that its prompt names.
    pub fn launch<'a>(
        root: &str,
        key: &str,
        lines: &'a [String],
    ) -> Result<(&'a str, &'a str), String> {
        let kind = one(lines, "agent-type ")?;
        let given = [kind, one(lines, "model ")?, one(lines, "effort ")?];
        let assigned = if key.starts_with('@') {
            ASSIGNED
        } else {
            OWNER
        };
        if given != assigned {
            return Err(format!("{given:?} is not {assigned:?}"));
        }
        let name = kind.strip_prefix("larch:").unwrap_or(kind);
        let agent = Path::new(root).join(format!("agents/{name}.md"));
        if !agent.is_file() {
            return Err(format!("the package has no agent `{kind}`"));
        }
        let brief = prompted_brief(one(lines, "prompt ")?).ok_or("the prompt names no brief")?;
        if !Path::new(brief).is_file() {
            return Err(format!("no brief at {brief}"));
        }
        Ok((one(lines, "description ")?, brief))
    }

    /// What `call` gives `session` for the run `run`.
    fn to_session(run: &str, call: &str) -> Result<Vec<String>, String> {
        let words = words(call)?;
        let rest = words.strip_prefix(&["session", "--run", run].map(str::to_owned));
        rest.map(<[String]>::to_vec)
            .ok_or_else(|| format!("`{call}` is no session's of {run}"))
    }

    /// What the `then` line of an action has the session answer, with `given` for what
    /// it leaves open.
    pub fn then(
        run: &str,
        lines: &[String],
        given: &[(&str, &str)],
    ) -> Result<Vec<String>, String> {
        let line = one(lines, "then ")?;
        let mut call = line.to_owned();
        for (open, word) in given {
            if !call.contains(open) {
                return Err(format!("`{line}` has no {open}"));
            }
            call = call.replace(open, word);
        }
        if call.contains('<') {
            return Err(format!("`{line}` can't be run"));
        }
        to_session(run, &call)
    }

    /// `text` with the paths typed out that a brief gives once, in its first lines.
    pub fn typed_out(text: &str) -> String {
        let given = text.lines().find(|it| it.starts_with("**Paths**"));
        let named = Regex::new(r"`(<[a-z ]+>)` is `([^`]+)`(?:, in a command `([^`]+)`)?")
            .expect("a pattern");
        let mut whole = text.to_owned();
        // A path can begin with one that was given before it.
        let all: Vec<_> = named.captures_iter(given.unwrap_or_default()).collect();
        for one in all.iter().rev() {
            let path = one.get(3).map_or(&one[2], |quoted| quoted.as_str());
            whole = whole.replace(&one[1], path);
        }
        whole
    }

    /// What the `or` line of an action has the session answer when the call failed. The
    /// host's words are one argument.
    pub fn failed(
        run: &str,
        lines: &[String],
        given: &[(&str, &str)],
    ) -> Result<Vec<String>, String> {
        let line = one(lines, "or ")?;
        let (call, why) = line.split_once(" --why ").ok_or(line)?;
        let why = given.iter().find(|it| it.0 == why).ok_or(line)?.1;
        let why = ["--why", why].map(str::to_owned);
        Ok([&to_session(run, call)?[..], &why].concat())
    }

    /// The owner's one command in `told` that ends a line with `rest`, as words.
    fn command(root: &str, told: &str, rest: &str) -> Result<Vec<String>, String> {
        let launcher = format!("\"{root}/scripts/larch.sh\" implement-epic ");
        let calls = told.lines().filter_map(|it| it.split_once(&launcher));
        // It is a line of its own in a brief, and what a wake says to do.
        let calls = calls.filter(|(before, _)| before.is_empty() || before.ends_with("prints: "));
        let read = |call: &str| {
            let mut read = words(call.strip_suffix(rest)?).ok()?;
            let is_turn = matches!(&read[..], [verb, run, _, step, _]
                if verb == "owner-turn" && run == "--run" && step == "--step");
            read.extend(rest.split_whitespace().map(str::to_owned));
            is_turn.then_some(read)
        };
        let mut calls = calls.filter_map(|it| read(it.1));
        match (calls.next(), calls.next()) {
            (Some(call), None) => Ok(call),
            _ => Err("not one command of its turn".to_owned()),
        }
    }

    /// The command of an owner's turn, from the text that woke it, or from its brief.
    pub fn turn(root: &str, told: &str) -> Result<Vec<String>, String> {
        command(root, told, "")
    }

    /// The command that gives an owner's account, from its brief.
    pub fn account_turn(root: &str, brief: &str) -> Result<Vec<String>, String> {
        command(root, brief, " --account <file>")
    }

    /// The hand-back in the form that `brief` shows, with the owner's `own` values.
    pub fn hand_back(brief: &str, own: &[(&str, &str)]) -> Result<String, String> {
        let form = brief
            .split("```text\n")
            .find(|it| it.starts_with("handback: "))
            .and_then(|it| it.split("```").next())
            .ok_or("the brief shows no hand-back")?;
        let mut text = Vec::new();
        let mut left: Vec<&str> = own.iter().map(|it| it.0).collect();
        for line in form.lines() {
            let (field, shown) = line.split_once(": ").ok_or("a line without a field")?;
            let value = own.iter().find(|it| it.0 == field).map_or(shown, |it| it.1);
            if value.contains('<') {
                return Err(format!("what is `{field}`?"));
            }
            left.retain(|it| *it != field);
            text.push(format!("{field}: {value}\n"));
        }
        if left.is_empty() {
            Ok(text.concat())
        } else {
            Err(format!("the form has no {left:?}"))
        }
    }

    /// An account with nothing to tell, below the headings that `brief` names.
    pub fn account(brief: &str) -> Result<String, String> {
        let line = brief
            .lines()
            .find(|it| it.contains("Its headings, in this order"));
        let line = line.ok_or("the brief names no headings")?;
        let named = Regex::new("`(## [a-z ]+)`").expect("a pattern");
        let all = named.captures_iter(line);
        let all: Vec<String> = all.map(|it| format!("{}\nnone\n", &it[1])).collect();
        Ok(all.concat())
    }

    /// What `next` the brief asks for, after an answer to the review's `request` or
    /// after the first push.
    pub fn next(brief: &str, request: Option<&str>) -> Result<String, String> {
        let form = if request.is_some() {
            "round <n> check"
        } else {
            "first review"
        };
        if !brief.contains(&format!("`next: {form}`")) {
            return Err(format!("the brief has no `next: {form}`"));
        }
        let Some(request) = request else {
            return Ok(form.to_owned());
        };
        let number = Regex::new(r"\d+").expect("a pattern");
        let number = number.find(request).ok_or("the request has no number")?;
        Ok(form.replace("<n>", number.as_str()))
    }

    /// Behavior 7 of #9576: an action without a line that its reader needs, or with
    /// another one, fails the run.
    #[test]
    fn a_missing_line_fails_the_run() {
        let whole = Whole::new(ForgeKind::GitHub, &[("s1", "a/app", "")], Plot::default());
        // Up to the first start, whose lines are then in hand.
        *whole.halts.borrow_mut() = Box::new(|it| it.starts_with("action start "));
        let lines = whole.goes();
        let name = lines[0].strip_prefix("action start ").expect("a start");
        let without = |lines: &[String], label: &str| -> Vec<String> {
            let all = lines.iter().filter(|it| !it.starts_with(label));
            all.cloned().collect()
        };
        let fails = |lines: &[String]| {
            let done = catch_unwind(AssertUnwindSafe(|| whole.agent(name, lines)));
            assert!(done.is_err(), "{lines:?}");
        };
        for label in [
            "description ",
            "agent-type ",
            "model ",
            "effort ",
            "prompt ",
            "then ",
        ] {
            fails(&without(&lines, label));
        }
        let changed = |from: &str, to: &str| -> Vec<String> {
            lines.iter().map(|it| it.replace(from, to)).collect()
        };
        for (from, to) in [
            ("agent-type larch:", "agent-type larch:no-"),
            // It is in the package, for protocol 2.
            ("epic-child-owner", "epic-fixer"),
            ("model opus", "model sonnet"),
            ("effort medium", "effort high"),
            ("brief-", "no-brief-"),
            ("--agent <its id>", ""),
            ("--started ", "--started x"),
        ] {
            fails(&changed(from, to));
        }
        // None of them started anybody, so the run goes on from there.
        whole.agent(name, &lines);
        let brief = launch(&whole.host.root, "s1", &lines).expect("a launch").1;
        let brief = typed_out(&fs::read_to_string(brief).expect("the brief"));
        let root = &whole.host.root;

        // The owner's own turn, by its brief and by a wake.
        let run = whole.host.dir();
        let wake = format!(
            "Do what this prints: \"{root}/scripts/larch.sh\" implement-epic owner-turn --run {run} --step s1"
        );
        let words = ["owner-turn", "--run", &run, "--step", "s1"];
        for told in [&brief, &wake] {
            assert_eq!(turn(root, told).expect("its turn"), words);
        }
        for wrong in ["owner-turn", "implement-epic", root.as_str(), "--run"] {
            assert!(turn(root, &wake.replace(wrong, "x")).is_err(), "{wrong}");
        }
        assert!(turn(root, &format!("{wake} --invalid")).is_err());
        assert!(turn(root, &wake.replace("prints: ", "prints: echo ")).is_err());
        let first = format!(
            "{} implement-epic {}\n",
            format_args!("\"{root}/scripts/larch.sh\""),
            words.join(" ")
        );
        assert!(brief.contains(&first));
        assert!(turn(root, &brief.replace(&first, "")).is_err());
        let last = account_turn(root, &brief).expect("the account's command");
        assert_eq!(last, [&words[..], &["--account", "<file>"]].concat());
        assert!(account_turn(root, &brief.replace(" --account <file>", "")).is_err());
        let expects = vec![format!("expects {run}/steps/s1/handback.md")];
        assert!(one(&expects, "expects ").is_ok());
        assert!(one(&[], "expects ").is_err());
        assert!(hand_back(&brief, &[]).is_err());
        assert!(hand_back(&brief.replace("handback: 3", ""), &[]).is_err());
        assert!(next(&brief.replace("round <n>", ""), Some("repair-1")).is_err());
        assert!(account(&brief.replace("Its headings", "")).is_err());
    }
}
