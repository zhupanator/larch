//! What the `session` command does by itself about a child of protocol 3 (#9558):
//! a rule in its way, a clone that is left, a skill that isn't done, and an agent
//! that runs on another model than its own.
#[cfg(test)]
mod child_ends_tests {
    use super::super::{
        names,
        recovering::recovering_tests::Says,
        session_command::session_command_tests::{Host, KINDS, verb},
    };
    use crate::implement_epic_commands::{
        binding::Pace, closing::kept_private, looping::record_answer, rule_change::settle,
    };
    use larch_core::implement_epic::{
        brief::lint_filled,
        epic_snapshot::said,
        forge::ForgeKind,
        table::{Step, StepKind, WaitingKind},
    };
    use std::{fs, path::Path};

    const RULE: &str = "Allow a second login\n\nCONTRIBUTING.md:12 allows one login. It cost a table here.\nIt should say: one login for each device.\n";

    /// A host whose `steps` have each its owner at work.
    fn at_work(kind: ForgeKind, steps: &[&str]) -> Host {
        let rows: Vec<(&str, &str)> = steps.iter().map(|step| (*step, "")).collect();
        let host = Host::new(kind, &rows).begun();
        let mut next = host.next();
        for step in steps {
            assert_eq!(next, format!("start {step}.1"));
            let (id, own) = (format!("id-{step}"), format!("{step} own"));
            next = host.started(&format!("{step}.1"), &id, &own);
        }
        assert_eq!(next, "wait -");
        host
    }

    /// The owner of `step` answers with `verdict`, `line` in its hand-back.
    fn answers(host: &Host, step: &str, verdict: &str, line: &str) {
        let next = if verdict == "more" {
            "implement the rest"
        } else {
            "-"
        };
        host.hand_back(step, verdict, next, None);
        let file = host.step_dir(step).join("handback.md");
        let text = fs::read_to_string(&file).expect("hand-back");
        let text = text.replace("end: handback", &format!("{line}\nend: handback"));
        fs::write(&file, text).expect("hand-back");
        host.after_given(step, &file);
        host.agent(&format!("id-{step}"), &format!("{step} own"), Says::Ended);
    }

    fn rule(host: &Host) -> String {
        let file = host.step_dir("a").join("rule.md");
        fs::write(&file, RULE).expect("the rule");
        file.display().to_string()
    }

    /// Acceptance 3: the change that an owner would want to a rule is an issue
    /// outside the epic, filed once, and holds nothing.
    #[test]
    fn a_rule_that_can_be_met_is_filed_outside_the_epic() {
        for kind in KINDS {
            let app = names(kind).app;
            let host = at_work(kind, &["a"]);
            let line = format!("found: rule {app} {}", rule(&host));
            answers(&host, "a", "more", &line);
            assert_eq!(host.next(), "wake a.2");
            let filed = || {
                let issues = host.looped.world.forge.state().issues.clone();
                let new = issues.into_values();
                new.filter(|issue| issue.title == "Allow a second login")
                    .collect::<Vec<_>>()
            };
            let [issue] = &filed()[..] else {
                panic!("{:?}", filed());
            };
            assert_eq!(issue.parent, None);
            assert!(
                issue.body.contains("one login for each device"),
                "{}",
                issue.body
            );
            assert_eq!(host.run.waiting().expect("rows"), []);
            assert_eq!(host.run.table().expect("table").steps.len(), 1);
            // Its next turn names it again, as a hand-back does until it is empty.
            host.started("a.2", "id-a", "a own");
            answers(&host, "a", "more", &line);
            assert_eq!(host.next(), "wake a.3");
            assert_eq!(filed().len(), 1);
        }
    }

    /// A rule's change that is, or may be, about security stays on this machine, as does
    /// any of a step that repairs a private finding. The step goes on, and the run says
    /// that there is one.
    #[test]
    fn a_private_change_of_a_rule_stays_here() {
        for (kind, by_words) in KINDS.into_iter().zip([true, false]) {
            let app = names(kind).app;
            let host = at_work(kind, &["a"]);
            let file = rule(&host);
            if by_words {
                let text = RULE.replace("It cost a table here", "An attacker gets in by it");
                fs::write(&file, text).expect("the rule");
            } else {
                fs::write(host.step_dir("a").join("private-C1-R1-F1.md"), "x").expect("private");
            }
            let before = host.looped.world.forge.state().issues.len();
            for (turn, next) in [("a", "wake a.2"), ("a.2", "wake a.3")] {
                if turn != "a" {
                    host.started(turn, "id-a", "a own");
                }
                answers(&host, "a", "more", &format!("found: rule {app} {file}"));
                assert_eq!(host.next(), next);
            }
            assert_eq!(host.looped.world.forge.state().issues.len(), before);
            let told = fs::read_to_string(host.run.dir.join("anomalies.md")).expect("told");
            assert_eq!(told.matches("stays on this machine").count(), 1, "{told}");
            assert!(told.contains("step a") && !told.contains("login"), "{told}");
        }
    }

    /// What an owner wrote about its own repository goes to no other project.
    #[test]
    fn a_rule_of_another_project_is_not_filed() {
        for kind in KINDS {
            let host = at_work(kind, &["a"]);
            let forge = &host.looped.world.forge;
            forge.add_project("other/place");
            let before = forge.state().issues.len();
            answers(
                &host,
                "a",
                "more",
                &format!("found: rule other/place {}", rule(&host)),
            );
            let lines = host.call(&[]);
            assert_eq!(lines[0], "action judge a.1");
            let line = lines.iter().find(|line| line.contains("not dealt with"));
            assert!(
                line.is_some_and(|it| it.contains("project of")),
                "{lines:?}"
            );
            assert_eq!(forge.state().issues.len(), before);
        }
    }

    /// Acceptance 3: whatever the operator decides, the owner gets it with its next
    /// request.
    #[test]
    fn the_owner_is_told_what_the_operator_decided() {
        for decided in ["yes, change it", "no, leave the rule"] {
            let host = at_work(ForgeKind::GitHub, &["a"]);
            answers(
                &host,
                "a",
                "escalate",
                &format!("escalate: rule {}", rule(&host)),
            );
            host.next();
            let rows = host.run.waiting().expect("rows");
            let run = host.dir();
            let note = format!("note=\"{decided}\" (answering {})", rows[0].reference);
            verb(&["set", "--run", &run, "a", &note]).expect("the note");
            let of = &rows[0].reference;
            let words = format!("answer {of}: {decided}");
            let pace = Pace::fake(0);
            record_answer(&host.looped.dir(), of, &words, None, &pace).expect("answer");
            verb(&["waiting-settle", "--run", &run, "--reference", of]).expect("settled");
            assert_eq!(host.next(), "wake a.2");
            host.woken("a.2", "id-a", "a own");
            let asked = verb(&["owner-turn", "--run", &run, "--step", "a"]).expect("turn");
            let told = (asked.lines.iter()).find(|line| line.starts_with("step-note "));
            assert!(
                told.is_some_and(|it| it.contains(decided)),
                "{:?}",
                asked.lines
            );
        }
    }

    /// Acceptance 3: a step whose purpose is the rule's change asks the operator, and
    /// two others go on.
    #[test]
    fn a_rule_that_cannot_be_met_holds_its_step_alone() {
        for kind in KINDS {
            let host = at_work(kind, &["a", "b", "c"]);
            let line = format!("escalate: rule {}", rule(&host));
            answers(&host, "a", "escalate", &line);
            answers(&host, "b", "more", "left: none");
            assert_eq!(host.next(), "wake b.2");
            assert_eq!(
                host.started("b.2", "id-b", "b own"),
                "send notice:questions"
            );
            assert_eq!(host.next(), "wait -");
            let rows = host.run.waiting().expect("rows");
            let [row] = &rows[..] else {
                panic!("{rows:?}");
            };
            assert_eq!(
                (row.kind, &row.holds),
                (WaitingKind::Question, &vec!["a".to_owned()])
            );
            assert!(row.why.contains("Allow a second login"), "{}", row.why);
            answers(&host, "c", "more", "left: none");
            assert_eq!(host.next(), "wake c.2");
        }
    }

    /// Everyone who reads the epic reads a question. One whose reason is, or may be,
    /// about security says where that is, and holds its step all the same.
    #[test]
    fn a_question_on_a_rule_tells_nothing_private() {
        let host = at_work(ForgeKind::GitHub, &["a"]);
        let file = rule(&host);
        let text = RULE.replace("It cost a table here", "An attacker gets in by it");
        fs::write(&file, text).expect("the rule");
        answers(&host, "a", "escalate", &format!("escalate: rule {file}"));
        host.next();
        let rows = host.run.waiting().expect("rows");
        let [row] = &rows[..] else {
            panic!("{rows:?}");
        };
        assert_eq!(row.holds, ["a"]);
        assert!(
            row.why.contains(".md of the step's directory"),
            "{}",
            row.why
        );
        assert!(!row.why.contains("attacker") && !row.why.contains("login"));
    }

    /// So does one of a step that repairs a private finding, in any words, and one whose
    /// file has a telling name. What is quoted is redacted before it is cut.
    #[test]
    fn a_question_on_a_rule_quotes_what_everyone_may_read() {
        let host = at_work(ForgeKind::GitHub, &["a", "b"]);
        let secret = format!("ghp_{}", "a1B2c3D4".repeat(5));
        let text = format!("Allow it\n\n{} {secret} more\n", "x".repeat(570));
        fs::write(host.step_dir("b").join("rule.md"), text).expect("the rule");
        answers(&host, "b", "escalate", "escalate: rule rule.md");
        let file = host.step_dir("a").join("how-to-get-in.md");
        fs::write(&file, RULE).expect("the rule");
        fs::write(host.step_dir("a").join("private-C1-R1-F1.md"), "x").expect("private");
        let line = format!("escalate: rule {}", file.display());
        answers(&host, "a", "escalate", &line);
        host.next();
        let rows = host.run.waiting().expect("rows");
        let why = |step: &str| {
            let row = rows.iter().find(|it| it.holds == [step]);
            row.expect("a question").why.clone()
        };
        assert!(!why("b").contains("ghp_"), "{}", why("b"));
        let kept = why("a");
        assert!(
            !kept.contains("login") && !kept.contains("get-in"),
            "{kept}"
        );
        let name = kept
            .split("machine: ")
            .nth(1)
            .and_then(|it| it.split(' ').next());
        let whole = fs::read_to_string(host.step_dir("a").join(name.expect("a file")));
        assert_eq!(whole.expect("the change"), RULE);
        let report = kept_private(&host.run).expect("files");
        assert!(
            report.iter().any(|it| it.contains("/a/rule-kept-")),
            "{report:?}"
        );
    }

    /// A long reason is cut at a sentence. The question says so and where the whole is, and
    /// another reason that begins alike is another question.
    #[test]
    fn a_question_says_what_it_leaves_out() {
        let host = at_work(ForgeKind::GitHub, &["a"]);
        let file = host.step_dir("a").join("rule.md");
        let ask = |last: &str| {
            let text = format!(
                "Allow it\n\nIt costs {}much. Not now. {last}\n",
                "much, ".repeat(90)
            );
            fs::write(&file, &text).expect("the rule");
            let line = format!("escalate rule {}", file.display());
            let verb = |_: &[&str]| panic!("nothing is filed");
            settle(&host.run, ("a", &host.step_dir("a")), &line, &verb).expect("asked");
            text
        };
        let texts = [ask(&"x".repeat(200)), ask(&"y".repeat(200))];
        let rows = host.run.waiting().expect("rows");
        assert_eq!(rows.len(), 2);
        for (row, text) in rows.iter().zip(texts) {
            let why = &row.why;
            assert!(why.contains(" Not now. […] 201 more characters"), "{why}");
            assert!(!why.contains("xxx") && !why.contains("yyy"), "{why}");
            let (_, rest) = why.split_once("out here: ").expect("the file");
            let name = rest.split(' ').next().expect("its name");
            let whole = fs::read_to_string(host.step_dir("a").join(name));
            assert_eq!(whole.expect("the whole"), text);
        }
    }

    /// What the command can't file stays the session's, with why.
    #[test]
    fn a_rule_without_its_file_is_the_sessions() {
        let host = at_work(ForgeKind::GitHub, &["a"]);
        answers(&host, "a", "more", "found: rule a/app /etc/hosts");
        let lines = host.call(&[]);
        assert_eq!(lines[0], "action judge a.1");
        let line = lines.iter().find(|line| line.contains("not dealt with"));
        assert!(
            line.is_some_and(|it| it.contains("isn't in the step's directory")),
            "{lines:?}"
        );
    }

    /// The clones of a step that is over are deleted by one job, which nothing
    /// waits for.
    #[test]
    fn a_step_that_is_over_is_cleaned_once() {
        let host = at_work(ForgeKind::GitHub, &["a", "b"]);
        fs::create_dir_all(host.step_dir("a").join("clones/own")).expect("clone");
        host.hand_back_read("a");
        host.agent("id-a", "a own", Says::Ended);
        host.finish("a");
        host.next();
        let jobs = host.live_jobs();
        let [(name, words)] = &jobs[..] else {
            panic!("{jobs:?}");
        };
        assert_eq!((&**name, &*words[2]), ("a:clean-1", "clean"));
        // It leaves the clone, and isn't made again.
        host.ended(
            name,
            &crate::implement_epic_commands::Outcome::ok(Vec::new()),
        );
        host.next();
        assert_eq!(host.live_jobs(), []);
    }

    /// Acceptance 4 and 8: what the session and the owner really get is short and
    /// filled, and asks for nothing that protocol 3 has no more.
    #[test]
    fn the_filled_briefs_are_short_and_name_nothing_gone() {
        let shipped = |name: &str| {
            let of = format!("../../skills/implement-epic/references/v3/{name}.md");
            fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(of)).expect("a brief")
        };
        let host = at_work(ForgeKind::GitLab, &["a"]);
        let owner = fs::read_to_string(host.step_dir("a").join("brief-own.md")).expect("brief");
        assert_eq!(lint_filled(&owner), [""; 0]);
        // The final review reads the interfaces of a PR's description in this form.
        let (_, form) = owner.split_once("```markdown\n").expect("the form");
        let (form, _) = form.split_once("```").expect("its end");
        let read = said("a/app#1", form);
        assert_eq!(read.len(), 1, "{read:?}");
        assert!(
            read[0]
                .text
                .contains("producers <files>; consumers <files>")
        );
        let filled = host.looped.dir().join("session-1-brief.md");
        let session = fs::read_to_string(filled).expect("the session's");
        assert!(session.len() > 10_000 && session.len() <= 29_000);
        assert_eq!(lint_filled(&session), [""; 0]);
        println!("owner {} session {}", owner.len(), shipped("session").len());
        assert!(owner.len() <= 17_000, "{}", owner.len());
        assert!(shipped("session").len() <= 29_000);
        for name in ["owner", "session", "skill-step"] {
            if name == "session" {
                // What stays in the inbox holds up all the other steps.
                let done = "Mark each `word`, `report`, `late` and `failure` done";
                assert!(shipped(name).contains(done));
            }
            if name == "skill-step" {
                // What each report has to say (#9558, behavior 10).
                for fact in [
                    "each failed attempt",
                    "each workaround",
                    "what its checks covered and what not",
                    "what triggers a failure",
                ] {
                    assert!(shipped(name).contains(fact), "{fact}");
                }
            }
            let text = shipped(name).to_lowercase();
            // The mark that a step's note has for what the session decided.
            let text = text.replace("`decided alone`", "");
            for gone in [
                " vote",
                "ballot",
                "fixer",
                "250,000",
                "tokens",
                "decided alone",
                "human review",
                "a person's review",
                "cargo",
                "clippy",
                "larch-lint",
                "make validate",
            ] {
                assert!(!text.contains(gone), "{name}: {gone}");
            }
        }
    }

    /// A skill whose agent ended with work left gets another agent.
    #[test]
    fn a_skill_that_is_not_done_gets_a_finish_agent() {
        for kind in KINDS {
            let host = Host::new(kind, &[]);
            let mut skill = Step::new("k", StepKind::Skill, None);
            skill.note = "/refresh".to_owned();
            let mut table = host.run.table().expect("table");
            table.steps.push(skill);
            host.run.save_table(&table).expect("table");
            host.run.step_dir("k").expect("directory");
            let host = host.begun();
            assert_eq!(host.next(), "start k.1");
            host.started("k.1", "id-k", "k skill");
            let text = "handback: 3\nrequest: k.1\nstep: k\nfinished: no\nwaiting for: one target\nend: handback\n";
            fs::write(host.step_dir("k").join("handback.md"), text).expect("hand-back");
            host.agent("id-k", "k skill", Says::Ended);
            assert_eq!(host.next(), "start k.2");
            assert!(host.step_dir("k").join("brief-skill-2.md").exists());
        }
    }

    /// Acceptance 7: an agent that the host runs on another model than its own is
    /// told once, and stops nothing.
    #[test]
    fn another_model_than_the_assigned_one_is_told_once() {
        let host = at_work(ForgeKind::GitHub, &["a"]);
        let runs_on = |model: &str| {
            let dir = host.looped.transcript.with_extension("");
            let line = serde_json::json!({
                "type": "assistant", "message": {"model": model}, "timestamp": "2026-01-01T00:00:00Z",
            });
            let file = dir.join("subagents/agent-id-a.jsonl");
            fs::write(file, format!("{line}\n")).expect("transcript");
        };
        let notes = || {
            let lines = host.call(&[]);
            assert_eq!(lines[0], "action wait -");
            let notes = lines
                .into_iter()
                .filter(|line| line.starts_with("note model "));
            notes.collect::<Vec<_>>()
        };
        runs_on("claude-opus-5-6-20261101");
        assert_eq!(notes(), Vec::<String>::new());
        runs_on("claude-opus-5-5");
        assert_eq!(
            notes(),
            [
                "note model step-owner id-a runs on claude-opus-5-5, not on claude-opus-5-6, which it is assigned"
            ]
        );
        assert_eq!(notes(), Vec::<String>::new());
    }
}
