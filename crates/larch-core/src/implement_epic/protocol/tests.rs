#[cfg(test)]
mod protocol_tests {
    use super::super::*;
    use crate::implement_epic::{
        scheduler::{Inputs, Limit, next, unmet},
        table::{StateTable, Step, StepKind, StepState, WaitingKind, WaitingRow, list},
    };
    use regex::Regex;
    use std::{
        collections::BTreeMap,
        path::{Path, PathBuf},
    };

    /// #9577: with several protocols to choose from, no number is advised that
    /// no record names.
    #[test]
    fn a_lost_pin_is_no_guess() {
        let advice = |newest| {
            let version = "99.1.0".to_owned();
            let active = newest;
            Runs {
                active,
                newest,
                version,
            }
            .pin_refused("the loop", "is missing")
        };
        assert!(advice(2).contains("or `2` if no record names one"));
        let several = advice(3);
        assert!(several.contains("the number of the protocol that the epic's state names"));
        assert!(several.contains("don't guess between 2 and 3"), "{several}");
        assert!(!several.contains("or `2`"), "{several}");
    }

    /// Every question's answer under protocols 1, 2 and 3.
    #[test]
    fn each_question_has_its_answer_under_each_protocol() {
        type Question = fn(u8) -> bool;
        let brought_by_two: [(&str, Question); 22] = [
            ("has_named_records", has_named_records),
            ("heads_its_state", heads_its_state),
            ("checks_blockers_at_landing", checks_blockers_at_landing),
            ("frees_by_project", frees_by_project),
            ("waits_for_other_heads", waits_for_other_heads),
            ("holds_by_note", holds_by_note),
            ("paces_projects", paces_projects),
            ("limits_runs", limits_runs),
            ("ranks_slots_by_state", ranks_slots_by_state),
            ("ignores_waiting_closes", ignores_waiting_closes),
            ("weighs_work_under_way", weighs_work_under_way),
            ("closes_skill_steps", closes_skill_steps),
            ("waits_by_event", waits_by_event),
            ("records_pr_states", records_pr_states),
            ("ends_without_pr", ends_without_pr),
            ("waits_for_parts", waits_for_parts),
            ("gives_up_in_place", gives_up_in_place),
            ("spares_finished_chores", spares_finished_chores),
            ("counts_children_by_close", counts_children_by_close),
            ("lands_given_heads", lands_given_heads),
            ("logs_conflicts", logs_conflicts),
            ("prices_driver_apart", prices_driver_apart),
        ];
        for (name, question) in brought_by_two {
            assert_eq!([1, 2, 3].map(question), [false, true, true], "{name}");
        }
        let brought_by_three: [(&str, Question); 13] = [
            ("names_requests", names_requests),
            ("binds_revision", binds_revision),
            ("keeps_owner", keeps_owner),
            ("drives_session", drives_session),
            ("decides_alone", decides_alone),
            ("keeps_phases", keeps_phases),
            ("keeps_landings", keeps_landings),
            ("keeps_remainders", keeps_remainders),
            ("lands_by_evidence", lands_by_evidence),
            ("needs_first_checkpoint", needs_first_checkpoint),
            ("reads_every_fault", reads_every_fault),
            ("names_reviewers", names_reviewers),
            ("quotes_paths", quotes_paths),
        ];
        for (name, question) in brought_by_three {
            assert_eq!([1, 2, 3].map(question), [false, false, true], "{name}");
        }
        let of_two_alone: [Question; 3] = [has_vote, has_fixer, replaces_by_context];
        for question in of_two_alone {
            assert_eq!([1, 2, 3].map(question), [false, true, false]);
        }
        assert_eq!(check_vote(2), Ok(()));
        assert!(check_vote(3).is_err_and(|why| why.contains("no vote")));
        assert_eq!(check_end_path(2), Ok(()));
        assert!(check_end_path(3).is_err_and(|why| why.contains("ends by itself")));
        assert_eq!([1, 2, 3, 4].map(runs), [false, true, true, false]);
        assert_eq!([2, 3].map(briefs), ["v2", "v3"]);
        let source = include_str!("../protocol.rs");
        let asked = source.matches("pub const fn ").count();
        assert_eq!(
            asked,
            brought_by_two.len() + brought_by_three.len() + of_two_alone.len() + 2,
            "a question without a test"
        );
    }

    #[test]
    fn an_epic_goes_on_only_in_a_larch_that_runs_its_protocol() {
        let runs = |newest| Runs {
            active: newest,
            newest,
            version: "1.2.3".to_owned(),
        };
        // What the release that goes back sets to 2: see `ACTIVE`.
        assert_eq!((ACTIVE, NEWEST), (3, 3));
        for (newest, protocol) in [(2, 2), (3, 2), (3, 3)] {
            assert_eq!(runs(newest).check("it", protocol), Ok(()));
        }
        // One refusal, whichever protocol it is of.
        for (newest, protocol, more) in [(3, 1, "larch 61.4.0 is the last"), (3, 4, ""), (2, 3, "")]
        {
            let refused = runs(newest).check("it", protocol).expect_err("refused");
            let own = ["protocol 2 alone", "protocols 2 to 3"][usize::from(newest == 3)];
            let start = format!(
                "it is of protocol {protocol}, and this larch, 1.2.3, runs {own}: nothing was changed. Go on with it in a larch that runs protocol {protocol}"
            );
            assert!(refused.starts_with(&start), "{refused}");
            assert!(refused.contains(more), "{refused}");
        }
        let agreed = |records: &[(&str, Option<u8>)]| runs(3).agreed(records);
        assert_eq!(agreed(&[("a", None), ("b", None)]), Ok(None));
        assert_eq!(
            agreed(&[("a", None), ("b", Some(2)), ("c", Some(2))]),
            Ok(Some(2))
        );
        let two = agreed(&[("a", Some(2)), ("b", None), ("c", Some(3))]).expect_err("two");
        for part in [
            "a is of protocol 2",
            "c of protocol 3",
            "1.2.3",
            "put it back",
        ] {
            assert!(two.contains(part), "{two}");
        }
    }

    fn step(name: &str, state: StepState, blocked_by: &str, merge_after: &str) -> Step {
        let mut step = Step::new(name, StepKind::Issue, Some("acme/widgets#1"));
        step.state = state;
        step.blocked_by = list(blocked_by);
        step.merge_after = list(merge_after);
        step
    }

    /// A plan with a landing its blocker holds, one its order holds, a person's
    /// note, a skill step that merged in one project, and a capped project.
    fn plan(protocol: u8) -> StateTable {
        let mut skill = step("skill", StepState::Doing, "-", "-");
        skill.kind = StepKind::Skill;
        skill.mr = list("acme/widgets#20,acme/gears#21");
        skill.head = list("merged,open");
        let mut person = step("person", StepState::Doing, "-", "-");
        person.kind = StepKind::Person;
        StateTable {
            steps: vec![
                step("first", StepState::Todo, "-", "-"),
                step("review", StepState::Review, "-", "-"),
                skill,
                person,
                step("blocked", StepState::Agreed, "first", "-"),
                step("ordered", StepState::Agreed, "-", "review"),
                step("freed", StepState::Todo, "skill", "-"),
                step("held", StepState::Todo, "-", "-"),
                step("last", StepState::Todo, "review", "-"),
            ],
            protocol,
            ..StateTable::default()
        }
    }

    fn lines(protocol: u8, cap: Option<usize>, limit: Option<Limit<'_>>) -> Vec<String> {
        let table = plan(protocol);
        let waiting = [WaitingRow {
            kind: WaitingKind::Question,
            reference: "q1".to_owned(),
            holds: list("held"),
            since: "2026-01-01T00:00:00Z".to_owned(),
            why: "why?".to_owned(),
        }];
        let caps: BTreeMap<String, usize> = cap
            .map(|cap| ("acme/widgets".to_owned(), cap))
            .into_iter()
            .collect();
        next(Inputs {
            recovering: &[],
            unfinished: &[],
            unstartable: &[],
            repaired: &[],
            table: &table,
            waiting: &waiting,
            running: &["review".to_owned()],
            agents: 6,
            draining: false,
            no_skill_steps: false,
            handed_back: &[],
            scripted: &[],
            operations: &BTreeMap::new(),
            caps: &caps,
            limit,
        })
        .expect("next")
    }

    /// B1 of #10465: a protocol newer than 2 took a table for protocol 1's.
    #[test]
    fn a_plan_runs_the_same_under_two_and_three() {
        let counted = ["review".to_owned()];
        let limit = Some(Limit {
            n: 2,
            counted: &counted,
        });
        for (cap, limit) in [
            (None, None),
            (Some(3), None),
            (None, limit),
            (Some(1), limit),
        ] {
            let two = lines(2, cap, limit);
            assert_eq!(two, lines(3, cap, limit), "{cap:?} {limit:?}");
            assert_ne!(
                two,
                lines(1, cap, limit),
                "{cap:?} {limit:?}: a plan that shows nothing"
            );
        }
        let held = |protocol: u8| {
            let table = plan(protocol);
            ["blocked", "ordered", "freed"]
                .map(|name| unmet(&table, table.get(name).expect("step")))
        };
        let blocked = Some("blocked_by first".to_owned());
        let ordered = Some("merge_after review".to_owned());
        assert_eq!(held(2), [blocked, ordered.clone(), None]);
        assert_eq!(held(3), held(2));
        assert_eq!(held(1), [None, ordered, None]);
    }

    #[test]
    fn a_table_read_for_three_stays_one_of_three() {
        for protocol in [2, 3] {
            let text = plan(protocol).render();
            let read = StateTable::parse_for(&text, protocol).expect("table");
            assert_eq!(read, plan(protocol));
        }
        assert_eq!(plan(3).render(), plan(2).render());
    }

    fn sources(dir: &Path, found: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).expect("directory") {
            let path = entry.expect("entry").path();
            let named = |name: &str| path.file_name().is_some_and(|it| it == name);
            if path.is_dir() {
                if !named("tests") {
                    sources(&path, found);
                }
            } else if path.extension().is_some_and(|it| it == "rs") && !named("tests.rs") {
                found.push(path);
            }
        }
    }

    /// What compares a protocol's number: an operator beside a digit, or a match.
    fn comparison() -> Regex {
        Regex::new(
            r"(?x)
        protocol\w*(\(\))?[?)]*\s*(==|!=|<=|>=|<|>)\s*[&(*]*\d
        |\d\s*(==|!=|<=|>=|<|>)\s*[&(*]*[\w.]*protocol\b
        |match\s+[&(*]*[\w.]*protocol(\(\))?\??\s*[{,]
        |matches!\(\s*[&(*]*[\w.]*protocol\b
        |if\s+let\s+\(?\d.*=.*protocol\b
        |protocol\([^)]*\)\s*(==|!=)\s*Some\(\d
        |\bprotocol:\s*\d+\s*,\s*\.\.\s*\}",
        )
        .expect("regex")
    }

    #[test]
    fn only_this_module_compares_a_protocols_number() {
        let pattern = comparison();
        // The arms of a match on a parsed number are on lines of their own.
        let parsed =
            Regex::new(r"match\s+[\w:]*parse_protocol\([^{]*\{[^{}]*\bSome\(\d").expect("regex");
        assert!(parsed.is_match("match parse_protocol(&text) {\n    Some(2) => Ok(2),"));
        assert!(
            !parsed.is_match("match parse_protocol(&text) {\n    Some(it) if runs(it) => Ok(it),")
        );
        for shown in [
            "if protocol == 2 {",
            "if run.protocol()? != 2 {",
            "if 2 == table.protocol {",
            "match run.protocol()? {",
            "matches!(table.protocol, 2 | 3)",
            "if let (2, Some(x)) = (table.protocol, &y) {",
            "context.protocol >= 2",
            "if parse_protocol(&text) == Some(2) {",
            "C::StartRun(StartRunArgs { protocol: 1, .. }) => {",
        ] {
            assert!(pattern.is_match(shown), "{shown}");
        }
        assert!(!pattern.is_match("if protocol::has_vote(protocol) {"));

        let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let commands = crates.join("larch-cli/src/implement_epic_commands");
        let mut files = vec![commands.with_extension("rs")];
        sources(&commands, &mut files);
        sources(&crates.join("larch-core/src/implement_epic"), &mut files);
        sources(&crates.join("larch-core/src/review_engine"), &mut files);
        let engine = crates.join("larch-cli/src/review_engine_commands");
        files.push(engine.with_extension("rs"));
        sources(&engine, &mut files);
        let mut readers = Vec::new();
        for file in &files {
            let text = std::fs::read_to_string(file).expect("source");
            if parsed.is_match(&text) {
                readers.push(format!("{}: a parsed protocol", file.display()));
            }
            for line in text.lines().filter(|line| pattern.is_match(line)) {
                let code = line.trim();
                if !code.starts_with("//") {
                    readers.push(format!("{}: {code}", file.display()));
                }
            }
        }
        readers.retain(|one| !one.contains("implement_epic/protocol.rs: "));
        assert!(
            readers.is_empty(),
            "ask a question of `protocol` instead: {readers:?}"
        );
    }
}
