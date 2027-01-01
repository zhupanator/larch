//! Epics of protocol 3 whose session a debugger started (#10663): its host does what
//! an action's own lines say, and what the text for such a session says.
#[cfg(test)]
mod debugged_tests {
    use super::super::super::{
        names,
        session_command::session_command_tests::{Host, KINDS, verb},
    };
    use super::super::{
        shown::shown_tests::{failed, one, then},
        whole_epic_tests::{Plot, Whole},
    };
    use crate::implement_epic_commands::{
        Run,
        binding::Pace,
        debugging::{note_session, start_lines},
        handles::expand,
        origins::record_report,
    };
    use larch_core::implement_epic::{
        forge::ForgeKind,
        looping::{NOTICE_LINES, parse_session_for},
    };
    use std::{fs, path::Path};

    const ISSUE: &str = "larch/larch#7";

    /// What an owner logs of a bug of larch.
    fn bug(run: &str, step: &str, what: &str, more: &[&str]) {
        let by = format!("{step} own");
        let words = [
            "anomaly",
            "--run",
            run,
            "--step",
            step,
            "--by",
            &by,
            "--what",
            what,
            "--where",
            "land",
            "--instead",
            "again",
        ];
        verb(&[&words[..], more].concat()).expect("logged");
    }

    fn debug(host: &Host) {
        note_session(&host.looped.dir(), &host.run.session().1).expect("noted");
    }

    /// The text that the start of a debugged session names, as it is installed.
    fn rules(run: &Run) -> String {
        let lines = start_lines(run).expect("start-run");
        let file = one(&lines, "debugged: read ").expect("its rules");
        let file = file.strip_suffix(" whole before anything else");
        fs::read_to_string(file.expect("a file")).expect("the rules")
    }

    /// Run the command that `rules` gives as `form`, with `given` in its open places.
    fn by_the_rules(whole: &Whole, rules: &str, form: &str, given: &[(&str, &str)]) {
        assert!(rules.contains(&format!("`{form}`")), "no `{form}`");
        let mut call = form.replace("<handle>", &whole.handle);
        for (open, word) in given {
            call = call.replace(open, word);
        }
        let words = expand(call.split(' ').map(Into::into).collect()).expect("its handle");
        let words: Vec<&str> = words.iter().map(|it| it.to_str().expect("text")).collect();
        verb(&words).expect("recorded");
    }

    /// The owner of a child meets a bug of larch. Where the message reaches the
    /// debugger, its issue comes back. The epic closes in any case, and the hand-back
    /// has what nobody was told.
    fn a_bug_is_passed_on(kind: ForgeKind, reaches: bool) {
        let whole = Whole::new(kind, &[("s1", names(kind).app, "")], Plot::default());
        let run = whole.host.dir();
        assert_eq!(start_lines(&whole.host.run), Ok(Vec::new()));
        debug(&whole.host);
        let rules = rules(&whole.host.run);
        let (logs, mut is_logged) = (run.clone(), false);
        *whole.halts.borrow_mut() = Box::new(move |it| {
            if it == "action start s1.1" && !is_logged {
                is_logged = true;
                bug(&logs, "s1", "it fails", &[]);
            }
            it.starts_with("action send ") || it == "action judge inbox"
        });
        let (mut sent, mut reports) = (Vec::new(), 0);
        let mut lines = whole.goes();
        for _ in 0..5 {
            let words = match &*lines[0] {
                "action send notice:A1" => {
                    assert!(rules.contains("`action send notice:<entry>`"));
                    assert_eq!(one(&lines, "agent "), Ok("main"));
                    sent.push(one(&lines, "say ").expect("a message").to_owned());
                    if reaches {
                        let (dir, host) = (whole.host.looped.dir(), &whole.host.looped.transcript);
                        let text = format!("A1 of session 1: {ISSUE}, merged");
                        let pace = Pace::fake(Host::now());
                        let host = host.with_extension("");
                        record_report(&dir, "repair", &text, &host, &pace).expect("reported");
                        then(&run, &lines, &[]).expect("the answer")
                    } else {
                        let why = [("<what the host answered>", "no such agent")];
                        let words = failed(&run, &lines, &why).expect("the answer");
                        words.into_iter().map(str::to_owned).collect()
                    }
                }
                "action judge inbox" => {
                    let report = one(&lines, "line report ").expect("only a report");
                    let (id, rest) = report.split_once(' ').expect("its id");
                    let file = rest.split(' ').next_back().expect("its file");
                    assert!(fs::read_to_string(file).expect("it").contains(ISSUE));
                    let form = "anomaly --handle <handle> --entry <entry> --filed <issue>";
                    // As the text has it: the report names the session.
                    assert!(rules.contains("`1.A2` for `A2 of session 1`"));
                    let given = [("<entry>", "1.A1"), ("<issue>", ISSUE)];
                    by_the_rules(&whole, &rules, form, &given);
                    whole.by_the_text("inbox --handle <handle> --done <ids>", &[("<ids>", id)]);
                    reports += 1;
                    Vec::new()
                }
                _ => break,
            };
            let words: Vec<&str> = words.iter().map(String::as_str).collect();
            lines = whole.goes_on(whole.host.call(&words));
        }
        assert_eq!(lines[0], "action end phase-done", "{lines:?}");
        whole.finishes();
        let told = "larch bug A1 of session 1: it fails; where: land [met by s1 own, step s1, not blocking]; instead: again; issue: none known";
        assert_eq!(sent, [told]);
        assert_eq!(reports, usize::from(reaches));
        let logged = whole.host.run.read("anomalies.md");
        let is_filed = logged.contains(&format!("Filed as: {ISSUE}"));
        assert_eq!(is_filed, reaches, "{logged}");
        let back = whole.host.looped.dir().join("session-1.md");
        let back = fs::read_to_string(back).expect("the hand-back");
        assert_eq!(back.lines().any(|line| line == told), !reaches, "{back}");
    }

    #[test]
    fn a_bug_is_told_once_and_its_issue_recorded_on_github() {
        a_bug_is_passed_on(ForgeKind::GitHub, true);
    }

    #[test]
    fn a_bug_is_told_once_and_its_issue_recorded_on_gitlab() {
        a_bug_is_passed_on(ForgeKind::GitLab, true);
    }

    #[test]
    fn a_bug_that_cannot_be_told_is_in_the_hand_back_on_github() {
        a_bug_is_passed_on(ForgeKind::GitHub, false);
    }

    #[test]
    fn a_bug_that_cannot_be_told_is_in_the_hand_back_on_gitlab() {
        a_bug_is_passed_on(ForgeKind::GitLab, false);
    }

    /// A notice holds nothing, answered or not: also one whose answer is lost, and the
    /// run's record of them when it can't be read. One that comes to block is told again.
    #[test]
    fn a_notice_holds_no_step() {
        for kind in KINDS {
            let host = Host::new(kind, &[("a", ""), ("b", ""), ("c", "")]).begun();
            debug(&host);
            let run = host.dir();
            assert_eq!(host.next(), "start a.1");
            bug(&run, "a", "it fails", &[]);
            bug(&run, "a", "it fails", &["--private"]);
            assert_eq!(host.started("a.1", "id-a", "a own"), "send notice:A1");
            let inbox = || verb(&["inbox", "--run", &run]).expect("inbox").lines;
            assert_eq!(inbox(), ["empty"]);
            let lines = host.call(&[]);
            assert_eq!(lines[0], "action send notice:P1");
            assert!(!lines.join("\n").contains("it fails"), "{lines:?}");
            assert_eq!(host.after(&["--done", "notice:P1"]), "start b.1");
            bug(&run, "b", "it fails", &["--blocking"]);
            assert_eq!(host.started("b.1", "id-b", "b own"), "send notice:A1");
            fs::write(Path::new(&run).join("notices.tsv"), [0xff, b'\n']).expect("damaged");
            assert_eq!(host.next(), "start c.1");
            assert_eq!(host.started("c.1", "id-c", "c own"), "judge debugger");
            assert_eq!(host.next(), "wait -");
        }
    }

    /// The hand-back has room for the open ones, however many there are.
    #[test]
    fn the_hand_back_holds_every_open_notice() {
        let host = Host::new(ForgeKind::GitHub, &[("a", "")]).begun();
        debug(&host);
        host.ask("a");
        let all = 1..=NOTICE_LINES + 2;
        for number in all.clone() {
            bug(&host.dir(), "a", &format!("fault {number}"), &[]);
        }
        for number in all.clone() {
            assert_eq!(host.next(), format!("send notice:A{number}"));
        }
        let end = host.call(&[]);
        assert_eq!(end[0], "action end operator", "{end:?}");
        let back = fs::read_to_string(one(&end, "hand-back ").expect("a file")).expect("it");
        parse_session_for(&back, 1, 3).expect("its form");
        for number in all {
            let told = format!("larch bug A{number} of session 1: fault {number};");
            assert_eq!(back.matches(&told).count(), 1, "{back}");
        }
    }
}
