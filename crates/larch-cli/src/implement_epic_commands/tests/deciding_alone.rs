//! What a protocol-3 run does where it once asked the operator (#10679), on both fake
//! forges: the scripted host answers what the `session` command gives it, and nobody
//! answers a question.
#[cfg(test)]
pub(super) mod deciding_alone_tests {
    use super::super::{
        ODD_FOLDER, names,
        recovering::recovering_tests::Says,
        session_command::session_command_tests::{Host, KINDS, verb},
    };
    use crate::implement_epic_commands::{
        answering, binding::Pace, deciding_alone, looping::record_answer, outcomes, recovering,
        rule_change, waitlist::ask_once,
    };
    use larch_core::implement_epic::{
        deciding,
        forge::ForgeKind,
        sync::closed_early_question,
        table::{StepState, WaitingKind},
    };
    use std::{fs, path::Path};

    const LIFT: &str = "x/app#7 owes only an approval (one). Lift it? (lift x/app#7 at abc)";

    /// Every agent whose end nobody can tell has been silent for an hour more. Who they are.
    pub(in super::super) fn an_hour_later(host: &Host) -> String {
        let kept = host.looped.dir().join("silent.tsv");
        let text = fs::read_to_string(&kept).expect("who is silent");
        let hour = |line: &str| {
            let (who, since) = line.rsplit_once('\t').expect("a line");
            let since: i64 = since.parse().expect("seconds");
            format!("{who}\t{}\n", since - recovering::SILENT_SECONDS)
        };
        fs::write(&kept, text.lines().map(hour).collect::<String>()).expect("later");
        text
    }

    fn asks(host: &Host, step: &str, why: &str) -> String {
        let holds: Vec<String> = match step {
            "" => Vec::new(),
            step => vec![step.to_owned()],
        };
        ask_once(&host.run, &holds, why).expect("a question")
    }

    fn settled(host: &Host, question: &str, rest: &[&str]) -> Result<Vec<String>, String> {
        let run = host.dir();
        let words = ["settle-alone", "--run", &run, "--question", question];
        verb(&[&words[..], rest].concat()).map(|done| done.lines)
    }

    /// Each row of the waiting list, as `<kind> <reference>`.
    fn rows(host: &Host) -> Vec<String> {
        let rows = host.run.waiting().expect("rows").into_iter();
        rows.map(|row| format!("{} {}", row.kind.as_str(), row.reference))
            .collect()
    }

    fn questions(host: &Host) -> usize {
        let rows = host.run.waiting().expect("rows");
        let questions = rows.iter().filter(|row| row.kind == WaitingKind::Question);
        questions.count()
    }

    /// Start `step` by its next action, and have it land.
    fn lands(host: &Host, step: &str) {
        let start = format!("{step}.1");
        let (id, own) = (format!("id-{step}"), format!("{step} own"));
        host.started(&start, &id, &own);
        host.agent(&id, &own, Says::Ended);
        host.hand_back_read(step);
        host.finish(step);
    }

    /// The operator: "it should be able to decide all decidable questions by itself as
    /// often as is needed".
    fn decides(kind: ForgeKind) {
        let host = Host::new(kind, &[("a", "")]).begun();
        let same = "Is the old name in scope of a?";
        for (n, why) in [same, "Which of two?", same, "First or last?", same, same]
            .into_iter()
            .enumerate()
        {
            let question = asks(&host, "a", why);
            let lines = host.call(&[]);
            assert_eq!(lines[0], format!("action judge question:{question}"));
            let before = lines.iter().filter(|it| it.starts_with("before ")).count();
            let of_it = [0, 0, 1, 0, 2, 3][n];
            assert_eq!(before, of_it, "{lines:?}");
            // That is advice: the same decision again is as good as another.
            let told = lines.iter().any(|it| it.contains("take another way"));
            assert_eq!(told, of_it > 0, "{lines:?}");
            let done = settled(
                &host,
                &question,
                &["--decision", "it is", "--why", "the plan"],
            );
            assert_eq!(done, Ok(vec!["decided a".to_owned()]));
        }
        let note = host.run.table().expect("table").steps[0].note.clone();
        assert_eq!(deciding::entries(&note).count(), 6, "{note}");
        assert_eq!(deciding_alone::told(&host.run).expect("told").len(), 6);
        // And it goes on, and lands.
        assert_eq!(host.next(), "start a.1");
        lands(&host, "a");
        assert_eq!(questions(&host), 0);
        let next = host.next();
        assert!(!next.contains("operator"), "{next}");
    }

    #[test]
    fn a_step_decides_as_often_as_it_has_to_and_lands() {
        KINDS.into_iter().for_each(decides);
    }

    /// Each cause that is no wall and leaves no safe way: nothing is asked, the step is
    /// given up, what depends on it is held, the rest lands, and the end names it.
    fn gives_up(kind: ForgeKind, why: &str) {
        let host = Host::new(kind, &[("a", ""), ("b", "a"), ("c", "")]).begun();
        asks(&host, "a", why);
        assert_eq!(host.next(), "start c.1", "{why}");
        assert_eq!(rows(&host), ["decision a"], "{why}");
        lands(&host, "c");
        // All else has landed, so it is tried once more, by itself.
        assert_eq!(host.next(), "start a.1", "{why}");
        host.started("a.1", "id-a", "a own");
        asks(&host, "a", why);
        host.agent("id-a", "a own", Says::Ended);
        host.hand_back_read("a");
        let lines = host.call(&[]);
        assert_eq!(lines[0], "action end operator", "{lines:?}");
        let named = lines.iter().any(|line| line.contains("given up: a ("));
        assert!(named, "{lines:?}");
        assert_eq!(rows(&host), ["decision a"], "{why}");
        let state = host.run.table().expect("table").steps[1].state;
        assert_eq!(state, StepState::Todo);
        let told = deciding_alone::told(&host.run).expect("told");
        assert!(told[0].starts_with("given up a: "), "{told:?}");
    }

    #[test]
    fn what_has_no_safe_way_is_given_up_and_the_rest_lands() {
        let all = [
            "skill stopped (a.1): two targets are left",
            "chore refused, this run did nothing: no record",
            "chore stopped partway: one of two",
            "The recording of a landing can't be told",
            "x/app#7 was closed unmerged by its author: drop a, or what?",
        ];
        for (at, why) in all.into_iter().enumerate() {
            gives_up(KINDS[at % 2], why);
        }
    }

    /// A step whose issue a person closed is held while it is closed, and nobody opens it.
    fn closed(kind: ForgeKind) {
        let host = Host::new(kind, &[("a", ""), ("b", "")]).begun();
        let issue = format!("{}#2", names(kind).app);
        let set = |is_open: bool| {
            let mut forge = host.looped.world.forge.state();
            forge.issues.get_mut(&issue).expect("the issue").open = is_open;
        };
        set(false);
        asks(
            &host,
            "a",
            &closed_early_question(&issue, "a", StepState::Todo),
        );
        assert_eq!(host.next(), "start b.1");
        lands(&host, "b");
        assert_eq!(host.next(), "end operator");
        assert_eq!(rows(&host), ["decision a"]);
        host.run.write("ending", "").ok();
        set(true);
        verb(&["waiting-check", "--run", &host.dir()]).expect("checked");
        assert_eq!(rows(&host), Vec::<String>::new());
    }

    #[test]
    fn a_step_whose_issue_was_closed_goes_on_once_it_is_open() {
        KINDS.into_iter().for_each(closed);
    }

    /// A wall holds its own steps and what depends on them, and nothing settles it but the
    /// operator.
    fn wall(kind: ForgeKind) {
        let host = Host::new(kind, &[("a", ""), ("b", "a"), ("c", "")]).begun();
        let run = host.dir();
        let add = |rest: &[&str]| {
            let words = ["waiting-add", "--run", &run, "--kind", "question"];
            verb(&[&words[..], &["--holds", "a"], rest].concat()).map(|done| done.lines)
        };
        let why = add(&["--why", "Which?"]).expect_err("no wall is named");
        assert!(why.contains("settle-alone"), "{why}");
        add(&["--why", "No login", "--wall", "luck"]).expect_err("no such wall");
        add(&["--why", "No login at the registry", "--wall", "login"]).expect("a wall");
        let row = host.run.waiting().expect("rows").remove(0);
        assert_eq!(row.why, "Wall (login): No login at the registry");
        assert_eq!(host.next(), "start c.1");
        lands(&host, "c");
        assert_eq!(host.next(), "end operator");
        for rest in [["--decision", "without"], ["--decision", "another account"]] {
            let refused = settled(
                &host,
                &row.reference,
                &[&rest[..], &["--why", "x"]].concat(),
            );
            assert!(
                refused
                    .expect_err("a wall")
                    .contains("waits for the operator")
            );
        }
        assert_eq!(rows(&host), [format!("question {}", row.reference)]);
    }

    #[test]
    fn a_wall_holds_only_the_steps_behind_it() {
        KINDS.into_iter().for_each(wall);
    }

    /// What passes by itself: the rest goes on, then the session sleeps in long calls, and
    /// the step goes on once its pause is over. Each pause is longer, and none is the last.
    fn passes(kind: ForgeKind) {
        let host = Host::new(kind, &[("a", ""), ("b", "a"), ("c", "")]).begun();
        let down = "escalate infra the forge's CI is down";
        assert_eq!(deciding_alone::takes(&host.run, "a", down), Ok(true));
        assert_eq!(host.next(), "start c.1");
        lands(&host, "c");
        let lines = host.call(&[]);
        assert_eq!(lines[0], "action wait -", "{lines:?}");
        assert!(lines.contains(&format!("then session --run {} --rest", host.dir())));
        for (n, pause) in [600, 1200, 2400].into_iter().enumerate() {
            if n > 0 {
                deciding_alone::takes(&host.run, "a", down).expect("again");
            }
            let at = |ahead: i64| {
                let pace = Pace::fake(Host::now() + ahead);
                deciding_alone::settle_rows(&host.run, &pace).expect("settled");
                questions(&host)
            };
            assert_eq!(at(pause - 100), 1, "{pause}");
            assert_eq!(at(pause + 5), 0, "{pause}");
        }
        assert_eq!(rows(&host), Vec::<String>::new());
        assert_eq!(host.next(), "start a.1");
    }

    #[test]
    fn a_passing_wall_ends_by_itself_and_its_pauses_grow() {
        KINDS.into_iter().for_each(passes);
    }

    /// The owner whose result waited for the forge is woken once the pause is over.
    fn wakes(kind: ForgeKind) {
        let host = Host::new(kind, &[("a", "")]).begun();
        assert_eq!(host.next(), "start a.1");
        assert_eq!(host.started("a.1", "id-a", "a own"), "wait -");
        host.agent("id-a", "a own", Says::Ended);
        host.hand_back("a", "escalate", "-", None);
        let file = host.step_dir("a").join("handback.md");
        let text = fs::read_to_string(&file).expect("the hand-back");
        let line = "escalate: infra the forge's CI is down\nend: handback";
        fs::write(&file, text.replace("end: handback", line)).expect("its reason");
        host.after_given("a", &file);
        let lines = host.call(&[]);
        assert_eq!(lines[0], "action wait -", "{lines:?}");
        assert!(lines.iter().any(|it| it.contains("--rest")), "{lines:?}");
        let later = Pace::fake(Host::now() + 620);
        let lines = host.call_at(&later, &[]).expect("session").lines;
        assert_eq!(lines[0], "action wake a.2", "{lines:?}");
    }

    #[test]
    fn an_owner_goes_on_after_the_pause() {
        KINDS.into_iter().for_each(wakes);
    }

    /// A landing whose PR can't be read then is tried again after the pause.
    #[test]
    fn a_landing_is_tried_again_after_the_pause() {
        let host = Host::new(ForgeKind::GitHub, &[("a", "")]).begun();
        host.row("a", |row| {
            row.state = StepState::Agreed;
            row.mr = vec![format!("{}#7", names(ForgeKind::GitHub).app)];
            row.head = vec!["a".repeat(40)];
        });
        let dir = host.step_dir("a");
        fs::create_dir_all(&dir).expect("step");
        let of = "handback: 3\nrequest: a.1\nstep: a\nverdict: agreed\nend: handback\n";
        answering::settle(&host.run, &dir, of).expect("settled");
        outcomes::keep(&dir, "a.1", &[]).expect("kept");
        assert_eq!(host.next(), "wait -");
        host.end_job("a:land-1", 0);
        assert_eq!(host.next(), "wait -");
        assert_eq!(host.jobs(), ["a:land-1"]);
        let later = Pace::fake(Host::now() + 620);
        host.call_at(&later, &[]).expect("session");
        assert_eq!(host.jobs(), ["a:land-1", "a:land-2"]);
    }

    /// An owner of this session that is silent for an hour after its time was over counts
    /// as ended, and the next session goes on with its step.
    #[test]
    fn a_silent_owner_ends_with_its_session() {
        let host = Host::new(ForgeKind::GitHub, &[("a", "")]).begun();
        assert_eq!(host.next(), "start a.1");
        assert_eq!(host.started("a.1", "id-a", "a own"), "wait -");
        let at = |minutes: i64| {
            let pace = Pace::fake(Host::now() + minutes * 60);
            host.call_at(&pace, &[]).expect("session").lines
        };
        assert_eq!(at(31)[0], "action stop a.1");
        assert_eq!(at(60)[0], "action judge a");
        host.agent("id-a", "a own", Says::Quiet);
        // What may still act is told anew where that has changed.
        at(80);
        assert_eq!(at(85)[0], "action wait -");
        let lines = at(100);
        assert_eq!(lines[0], "action end host", "{lines:?}");
        assert_eq!(questions(&host), 0);
        let settled = fs::read_to_string(host.looped.dir().join("recovered.tsv"));
        assert!(settled.expect("its end").contains("agent-id-a"));
    }

    /// Another account is never tried: a login that is gone waits for a person.
    #[test]
    fn a_login_that_is_gone_is_a_wall() {
        let host = Host::new(ForgeKind::GitHub, &[("a", "")]).begun();
        let line = "escalate infra codex: the account is signed out";
        assert_eq!(deciding_alone::takes(&host.run, "a", line), Ok(true));
        assert_eq!(host.next(), "end operator");
        let why = host.run.waiting().expect("rows").remove(0).why;
        assert!(why.starts_with("Wall (login): "), "{why}");
    }

    /// Behavior 5: no verb of the session decides an approval, a rule of the repository,
    /// or an untrusted block alone.
    #[test]
    fn what_safety_keeps_for_the_operator_stays_theirs() {
        let host = Host::new(ForgeKind::GitHub, &[("a", "")]).begun();
        for why in [
            LIFT,
            "May step a change a rule of its repository? The size. Its owner says that nothing within the rule meets the step's purpose: none",
            "x/app#2's block did not run, for want of write access: the last editor",
        ] {
            let question = asks(&host, "a", why);
            deciding_alone::settle_rows(&host.run, &Pace::fake(Host::now() + 1_000_000))
                .expect("looked");
            for rest in [["--decision", "yes"], ["--why", "x"]] {
                let words = [&rest[..], &["--why", "x"]].concat();
                let words = if rest[0] == "--why" {
                    vec!["--give-up", "--why", "x"]
                } else {
                    words
                };
                settled(&host, &question, &words).expect_err(why);
            }
            assert_eq!(rows(&host), [format!("question {question}")], "{why}");
            host.run.save_waiting(&[]).expect("none");
        }
    }

    /// Words that the epic can't show are not written there, and an answer always wins.
    #[test]
    fn private_words_stay_private_and_an_answer_wins() {
        let host = Host::new(ForgeKind::GitLab, &[("a", "")]).begun();
        let question = asks(&host, "a", "Which folder?");
        let private = ["--decision", "/Users/somebody/private", "--why", "x"];
        settled(&host, &question, &private).expect_err("a path");
        let note = host.run.table().expect("table").steps[0].note.clone();
        assert!(!note.contains("somebody"), "{note}");
        let words = format!("answer {question}: the second");
        record_answer(&host.looped.dir(), &question, &words, None, &Pace::fake(0))
            .expect("the answer");
        let why = settled(&host, &question, &["--decision", "the first", "--why", "x"]);
        assert!(why.expect_err("answered").contains("the operator answered"));
        let next = host.next();
        assert!(!next.contains("question:"), "{next}");
    }

    /// A question of a broken session about an agent of no step held the epic for good,
    /// once the epic's review had added a child. Nothing is asked, and after an hour of
    /// silence the agent counts as ended.
    fn silent(kind: ForgeKind) {
        let mut host = Host::new(kind, &[("a", ""), ("b", "")]).begun();
        let app = names(kind).app;
        assert_eq!(host.next(), "start a.1");
        assert_eq!(host.started("a.1", "id-a", "a own"), "start b.1");
        let clone = host.step_dir("a").join("clones/app");
        let step = host.step_dir("a");
        fs::create_dir_all(clone.join(".git")).expect("clone");
        fs::write(clone.join(".git/config"), "[core]\n").expect("config");
        host.started("b.1", "id-b", "b own");
        host.agent("id-a", "a own", Says::Quiet);
        host.agent("id-b", "b own", Says::Ended);
        host.agent("id-r", &format!("red-main {app}"), Says::Quiet);
        host.broken_off_quietly(2);
        host.read_on();
        assert_eq!(host.next(), "wait -");
        assert_eq!(questions(&host), 0);
        assert!(clone.is_dir());
        // An hour later.
        assert!(an_hour_later(&host).contains("\tagent-id-r\t"));
        let mut next = host.next();
        if next == "wake b.2" {
            host.agent("id-b", "b own", Says::Working);
            next = host.after(&["--started", "b.2", "--agent", "id-b"]);
        }
        assert!(next.starts_with("start a."), "{next}");
        // Its successor has a clone of its own, and the old one can push nothing.
        assert!(!clone.exists());
        let left = step.join("clones-left/app-1/.git/config");
        let config = fs::read_to_string(left).expect("the clone left");
        assert!(config.contains("pushurl = /dev/null/"), "{config}");
        assert_eq!(questions(&host), 0);
    }

    #[test]
    fn a_silent_agent_of_a_broken_session_ends_by_itself() {
        KINDS.into_iter().for_each(silent);
    }

    /// A question that an earlier run left is settled by the same rule.
    #[test]
    fn a_question_of_an_earlier_run_is_settled_too() {
        let mut host = Host::new(ForgeKind::GitHub, &[("a", ""), ("b", "")]).begun();
        asks(&host, "a", "skill stopped (a.1): one target is left");
        asks(&host, "b", "Which of two?");
        // The epic's state block keeps the rows from run to run.
        let rows_left = host.run.waiting().expect("rows");
        host.broken_off_quietly(2);
        host.run.save_waiting(&rows_left).expect("rows");
        host.read_on();
        let next = host.next();
        assert!(next.starts_with("judge question:"), "{next}");
        assert!(rows(&host).contains(&"decision a".to_owned()));
    }

    /// Refused answers of a child's review are asked for again after a pause.
    #[test]
    fn refused_answers_are_asked_for_again() {
        let host = Host::new(ForgeKind::GitHub, &[("a", ""), ("b", "")]).begun();
        let why =
            "the review of step a can't go on after 4 calls: each answer to some work was refused";
        for pause in [600, 1200] {
            asks(&host, "a", why);
            let pace = |ahead| Pace::fake(Host::now() + ahead);
            deciding_alone::settle_rows(&host.run, &pace(pause - 100)).expect("looked");
            assert_eq!(questions(&host), 1);
            deciding_alone::settle_rows(&host.run, &pace(pause + 5)).expect("looked");
            assert_eq!(rows(&host), Vec::<String>::new());
        }
    }

    /// A rule's file in a folder with a space and an apostrophe in its name, as a printed
    /// command quotes it and not (#10681).
    #[test]
    fn a_rules_file_may_have_a_space_in_its_path() {
        let host = Host::new(ForgeKind::GitHub, &[("a", "")]).begun();
        let dir = host.step_dir("a").join(ODD_FOLDER);
        fs::create_dir_all(&dir).expect("folder");
        assert!(ODD_FOLDER.contains(' ') && ODD_FOLDER.contains('\''));
        let file = dir.join("the rule.md").display().to_string();
        let quoted = larch_core::shell_quote(&file);
        for (n, path) in [&file, &quoted].into_iter().enumerate() {
            let text = format!("# The size {n}\n\nIt is too small for the step.\n");
            fs::write(Path::new(&file), text).expect("the rule");
            let filed = std::cell::RefCell::new(Vec::new());
            let own = |words: &[&str]| {
                filed
                    .borrow_mut()
                    .extend(words.iter().map(|&it| it.to_owned()));
                Ok(crate::implement_epic_commands::Outcome::ok(vec![
                    "filed".to_owned(),
                ]))
            };
            let at = ("a", &*host.step_dir("a"));
            for line in [
                format!("found rule x/app {path}"),
                format!("escalate rule {path}"),
            ] {
                assert_eq!(rule_change::settle(&host.run, at, &line, &own), Ok(true));
            }
            let filed = filed.into_inner();
            assert!(filed.contains(&"x/app".to_owned()), "{filed:?}");
            assert!(
                filed.iter().any(|it| it.ends_with("the rule.md")),
                "{filed:?}"
            );
        }
        assert_eq!(questions(&host), 2);
    }
}
