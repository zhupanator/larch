//! What a run finds under protocol 2 (#9206): `found`'s arguments, its
//! checks before filing, retries, `--issue`, the found row's date, and
//! adoption at the child limit or after a passing failure, on both fake
//! forges.
#[cfg(test)]
mod found_v2_tests {
    use super::super::{World, block_on, lines, names};
    use crate::implement_epic_commands::{
        FoundArgs, Outcome, Run,
        checkpoint::{check_waiting, sync_children},
        steps,
    };
    use crate::launcher_support::unread_stays;
    use larch_core::implement_epic::{
        forge::{FailureKind, ForgeKind},
        scheduler,
        sync::unadopted_marker,
        table::{StateTable, Step, StepKind, StepState},
        utc_now,
    };
    use larch_test_support::{CallHook, FakeIssue, run_account};

    fn issue(kind: ForgeKind, number: u32) -> String {
        format!("{}#{number}", names(kind).app)
    }

    /// An epic with children `#2` to `#5` worked by steps `s1`, `s2`, `s4`
    /// and `s7`, and a run of `protocol`.
    fn world(kind: ForgeKind) -> World {
        let n = names(kind);
        let world = World::new(kind, n.epic);
        world.forge.add_project(n.app);
        world.forge.add_issue(n.epic, "[EPIC] Ship it", "Plan.\n");
        let mut steps = Vec::new();
        for (name, number) in [("s1", 2), ("s2", 3), ("s4", 4), ("s7", 5)] {
            let reference = issue(kind, number);
            world
                .forge
                .add_issue(&reference, &format!("Leaf {number}"), "A leaf.\n");
            world
                .forge
                .state()
                .issues
                .get_mut(&reference)
                .expect("child")
                .parent = Some(n.epic.to_owned());
            steps.push(Step::new(name, StepKind::Issue, Some(&reference)));
        }
        world
            .run
            .save_table(&StateTable::new(steps))
            .expect("table");
        world
    }

    /// A bug found in `s2` against `s1`, titled `title`.
    fn args(world: &World, kind: ForgeKind, title: &str) -> FoundArgs {
        let body = world.run.dir.join("found-body.md");
        std::fs::write(&body, "Found.\n").expect("body");
        FoundArgs {
            run: world.run.dir.clone(),
            kind: "bug".to_owned(),
            step: "s2".to_owned(),
            project: names(kind).app.to_owned(),
            title: title.to_owned(),
            body_file: body,
            against: Some("s1".to_owned()),
            ..FoundArgs::default()
        }
    }

    fn found(args: &FoundArgs) -> Result<Outcome, String> {
        steps::found(args)
    }

    /// The issue a `filed` or `commented` line names.
    fn named(line: &str) -> String {
        line.split('\t').nth(1).expect("issue").to_owned()
    }

    fn today() -> String {
        utc_now()[..10].to_owned()
    }

    fn found_text(world: &World) -> String {
        world.run.read("found.tsv")
    }

    /// #9945: what was found before is not forgotten, and nothing is filed.
    #[test]
    fn an_unread_list_of_the_found_refuses_a_filing() {
        let kind = ForgeKind::GitHub;
        let world = world(kind);
        lines(found(&args(&world, kind, "A leak")));
        let filed = world.forge.state().issues.len();
        let another = args(&world, kind, "Another");
        for refused in unread_stays(&world.run.dir.join("found.tsv"), || found(&another)) {
            assert!(refused.expect_err("refused").contains("found.tsv"));
        }
        assert_eq!(world.forge.state().issues.len(), filed);
        lines(found(&another));
        assert_eq!(world.run.found().expect("found").len(), 2);
    }

    /// Acceptance 1: labels, blockers, a merge order, and the found row.
    fn files_a_bug_with_its_columns(kind: ForgeKind) {
        let world = world(kind);
        let mut bug = args(&world, kind, "A leak");
        bug.step = "s4".to_owned();
        bug.against = Some("s2".to_owned());
        bug.labels = Some("sec,ui".to_owned());
        bug.blocked_by = Some("s4".to_owned());
        bug.merge_after = Some("s7:agreed".to_owned());
        let printed = lines(found(&bug));
        let filed = named(&printed[0]);
        assert_eq!(
            printed[0],
            format!("filed\t{filed}\thttps://forge.test/{filed}"),
            "{printed:?}"
        );
        let number = filed.rsplit('#').next().expect("number");
        assert_eq!(printed[1..], [format!("added\tb{number}")], "{printed:?}");
        assert_eq!(
            world.forge.state().issues[&filed].labels,
            ["bug", "sec", "ui"]
        );
        assert_eq!(
            world.forge.state().issues[&filed].parent.as_deref(),
            Some(names(kind).epic)
        );
        let table = world.run.table().expect("table");
        let first = &table.steps[0];
        assert_eq!(first.name, format!("b{number}"));
        assert_eq!(
            (first.kind, first.state, first.issue.as_deref()),
            (StepKind::Issue, StepState::Todo, Some(filed.as_str()))
        );
        assert_eq!(first.blocked_by, ["s4"]);
        assert_eq!(first.merge_after, ["s7:agreed"]);
        assert!(
            found_text(&world).ends_with(&format!("{filed}\ts4\ts2\t{}\t-\n", today())),
            "{}",
            found_text(&world)
        );

        // A person step goes on the waiting list holding `--holds`.
        let mut person = args(&world, kind, "Decide it");
        person.kind = "person".to_owned();
        person.against = Some("none".to_owned());
        person.name = Some("decide".to_owned());
        person.holds = Some("s2".to_owned());
        let printed = lines(found(&person));
        assert_eq!(printed[1], "added\tdecide");
        let waiting = world.run.waiting().expect("waiting");
        assert_eq!(waiting.len(), 1);
        assert_eq!(
            (waiting[0].reference.as_str(), waiting[0].holds.as_slice()),
            ("decide", ["s2".to_owned()].as_slice())
        );
        assert_eq!(
            world.forge.state().issues[&named(&printed[0])].labels.len(),
            0
        );
    }

    /// Acceptance 2: refusals file nothing and change nothing.
    fn refuses_before_filing(kind: ForgeKind) {
        let world = world(kind);
        let state = world.run.read("state.tsv");
        let calls = world.forge.state().calls.len();
        let issues = world.forge.state().issues.len();
        let mut cases: Vec<(FoundArgs, &str)> = Vec::new();
        let mut missing = args(&world, kind, "A leak");
        missing.against = None;
        cases.push((missing, "`--against` is required under protocol 2"));
        let mut malformed = args(&world, kind, "A leak");
        malformed.against = Some("s 1".to_owned());
        cases.push((
            malformed,
            "`--against` `s 1` is neither `none` nor a step name",
        ));
        let mut cell = args(&world, kind, "A | leak");
        cell.against = Some("s1".to_owned());
        cases.push((cell, "`--title` holds a tab, a `|` or a line break"));
        let mut blocker = args(&world, kind, "A leak");
        blocker.blocked_by = Some("s4,s99:agreed".to_owned());
        cases.push((
            blocker,
            "`--blocked-by` names `s99:agreed`, which is no step",
        ));
        let mut order = args(&world, kind, "A leak");
        order.merge_after = Some("s4:merged".to_owned());
        cases.push((order, "`--merge-after` names `s4:merged`, which is no step"));
        let mut both = args(&world, kind, "A leak");
        both.blocked_by = Some("s4,s4:agreed".to_owned());
        cases.push((both, "step `new` is blocked by both `s4` and `s4:agreed`"));
        let mut taken = args(&world, kind, "A leak");
        taken.name = Some("s4".to_owned());
        cases.push((taken, "`--name` `s4` is already a step"));
        let mut bug_of = args(&world, kind, "A leak");
        bug_of.bug_of = Some("s1".to_owned());
        cases.push((bug_of, "`--bug-of` is protocol 1's"));
        for (case, why) in &cases {
            let error = found(case).map(|outcome| outcome.lines).expect_err(why);
            assert!(error.starts_with(why), "{error}");
        }
        assert_eq!(world.run.read("state.tsv"), state);
        assert_eq!(world.forge.state().calls.len(), calls);
        assert_eq!(world.forge.state().issues.len(), issues);
        assert_eq!(found_text(&world), "");
    }

    /// Acceptance 3: a retry with `--name` comments on its step's issue,
    /// never on an older open issue with the same title.
    fn a_retry_comments_on_its_own_issue(kind: ForgeKind) {
        let world = world(kind);
        let mut retry = args(&world, kind, "Retry me");
        retry.name = Some("leak".to_owned());
        let first = lines(found(&retry));
        let filed = named(&first[0]);
        assert_eq!(first[1], "added\tleak");
        // An open issue with the same title that a title search finds first.
        let older = issue(kind, 10);
        world.forge.add_issue(&older, "Retry me", "Older.\n");
        std::fs::write(&retry.body_file, "It leaks again.\n").expect("body");
        let second = lines(found(&retry));
        assert!(
            second[0].starts_with(&format!("commented\t{filed}\thttps://forge.test/{filed}#")),
            "{second:?}"
        );
        assert_eq!(second[1], "already\tleak\ttodo");
        assert_eq!(world.forge.state().issues[&older].comments.len(), 0);
        assert_eq!(world.forge.state().issues[&filed].comments.len(), 1);
        assert_eq!(world.run.found().expect("found").len(), 1);

        // A step named so whose issue has another title is no retry.
        retry.title = "Another".to_owned();
        let refused = found(&retry).map(|outcome| outcome.lines);
        assert!(
            refused
                .as_ref()
                .is_err_and(|why| why.starts_with("`--name` `leak` is already a step")),
            "{refused:?}"
        );
    }

    /// Acceptance 4: `--issue` comments on an open issue with the title, and
    /// is refused for a closed one or another title.
    fn comments_on_a_named_issue(kind: ForgeKind) {
        let world = world(kind);
        let mut named_issue = args(&world, kind, "Leaf 5");
        named_issue.issue = Some(5);
        let printed = lines(found(&named_issue));
        let five = issue(kind, 5);
        assert!(
            printed[0].starts_with(&format!("commented\t{five}\t")),
            "{printed:?}"
        );
        assert_eq!(printed[1], "already\ts7\ttodo");
        assert_eq!(printed.len(), 2, "{printed:?}");

        named_issue.title = "Leaf 4".to_owned();
        assert_eq!(
            found(&named_issue).map(|outcome| outcome.lines),
            Err(format!("`--issue` {five} is not titled `--title`"))
        );
        world
            .forge
            .state()
            .issues
            .get_mut(&five)
            .expect("five")
            .open = false;
        named_issue.title = "Leaf 5".to_owned();
        assert_eq!(
            found(&named_issue).map(|outcome| outcome.lines),
            Err(format!("`--issue` {five} is closed"))
        );
        assert_eq!(world.forge.state().issues[&five].comments.len(), 1);
    }

    /// Acceptance 5: an open issue with the title gets a comment, and no
    /// second row or step.
    fn an_open_issue_with_the_title_gets_a_comment(kind: ForgeKind) {
        let world = world(kind);
        let bug = args(&world, kind, "A leak");
        let first = lines(found(&bug));
        let filed = named(&first[0]);
        let second = lines(found(&bug));
        assert!(
            second[0].starts_with(&format!("commented\t{filed}\t")),
            "{second:?}"
        );
        let number = filed.rsplit('#').next().expect("number");
        assert_eq!(second[1], format!("already\tb{number}\ttodo"));
        assert_eq!(world.run.found().expect("found").len(), 1);
        assert_eq!(world.run.table().expect("table").steps.len(), 5);
    }

    /// #9565: a filing is known by its marker, though its issue has another title
    /// now. A marker that another account copied counts for nothing.
    fn a_marked_issue_is_found_whatever_its_title(kind: ForgeKind) {
        let world = world(kind);
        let mut bug = args(&world, kind, "A leak");
        let marker = "<!-- a mark -->";
        bug.marker = Some(marker.to_owned());
        std::fs::write(&bug.body_file, format!("Found.\n\n{marker}\n")).expect("body");
        let copied = format!("{}#40", names(kind).app);
        world.forge.add_issue(&copied, "Another", marker);
        let retitle = |name: &str, title: &str, login: &str| {
            let edited = |issue: &mut FakeIssue| {
                title.clone_into(&mut issue.title);
                if let Some(author) = &mut issue.author {
                    login.clone_into(&mut author.login);
                }
            };
            (world.forge.state().issues.get_mut(name)).map_or_else(|| panic!("{name}"), edited);
        };
        retitle(&copied, "Another", "mallory");
        let filed = lines(found(&bug));
        assert!(filed[0].starts_with("filed\t"), "{filed:?}");
        let filed = named(&filed[0]);
        retitle(&filed, "A leak of handles", &run_account().login);
        assert_eq!(named(&lines(found(&bug))[0]), filed);
        assert_eq!(world.forge.state().issues[&filed].comments.len(), 0);
    }

    fn marked(world: &World, kind: ForgeKind, filed: &str) -> usize {
        world.forge.state().issues[names(kind).epic]
            .comments
            .iter()
            .filter(|comment| {
                comment
                    .body
                    .lines()
                    .any(|line| line == unadopted_marker(filed))
            })
            .count()
    }

    /// Acceptance 6: a child-limit refusal marks `adopt` and the epic once,
    /// asks nothing, and child sync does not try again.
    fn at_the_child_limit(kind: ForgeKind) {
        let world = world(kind);
        world.forge.script_refusal(
            "add_child",
            FailureKind::ChildLimit,
            "the epic is at its limit",
        );
        let bug = args(&world, kind, "A leak");
        let printed = lines(found(&bug));
        let filed = named(&printed[0]);
        assert_eq!(
            printed[2],
            format!("adopt\t{filed}\tno: child limit"),
            "{printed:?}"
        );
        assert!(world.run.found().expect("found")[0].child_limit);
        assert!(found_text(&world).ends_with("\tno: child limit\n"));
        assert_eq!(marked(&world, kind, &filed), 1);
        assert_eq!(world.run.waiting().expect("waiting").len(), 0);

        // A second such `found` posts no second comment.
        world.forge.script_refusal(
            "add_child",
            FailureKind::ChildLimit,
            "the epic is at its limit",
        );
        let again = lines(found(&bug));
        assert_eq!(again[2], format!("adopt\t{filed}\tno: child limit"));
        assert_eq!(marked(&world, kind, &filed), 1);

        // A later checkpoint does not try again.
        let synced = block_on(sync_children(world.dyn_forge(), &world.run)).expect("sync");
        assert!(
            synced.contains(&format!("unadopted {filed} child limit")),
            "{synced:?}"
        );
        assert_eq!(world.forge.state().issues[&filed].parent, None);
        assert_eq!(world.run.waiting().expect("waiting").len(), 0);

        // Once the epic has room, a third `found` adopts the issue and
        // clears the mark.
        let third = lines(found(&bug));
        assert_eq!(third.len(), 2, "{third:?}");
        assert_eq!(
            world.forge.state().issues[&filed].parent.as_deref(),
            Some(names(kind).epic)
        );
        assert!(!world.run.found().expect("found")[0].child_limit);
        assert!(found_text(&world).ends_with(&format!("\t{}\t-\n", today())));
    }

    /// The refusals a forge gives for an add of an issue that is already a
    /// child: the epic is full, this issue among its children, or, as GitHub
    /// says, a sub-issue has one parent (#9473).
    const REFUSED_CHILD: [(FailureKind, &str); 2] = [
        (FailureKind::ChildLimit, "the epic is at its limit"),
        (
            FailureKind::OtherParent,
            "Sub issue may only have one parent",
        ),
    ];

    /// `found` on `#5`, a child of the epic.
    fn on_a_child(world: &World, kind: ForgeKind) -> FoundArgs {
        let mut named_issue = args(world, kind, "Leaf 5");
        named_issue.issue = Some(5);
        named_issue
    }

    /// A refused add of an issue already a child of the epic is adoption: it
    /// marks nothing, prints no line, and clears an earlier mark.
    fn an_issue_already_a_child_is_adopted(kind: ForgeKind) {
        for (failure, text) in REFUSED_CHILD {
            let world = world(kind);
            world.forge.script_refusal("add_child", failure, text);
            let named_issue = on_a_child(&world, kind);
            let printed = lines(found(&named_issue));
            let five = issue(kind, 5);
            assert_eq!(printed.len(), 2, "{printed:?}");
            assert_eq!(printed[1], "already\ts7\ttodo");
            assert!(found_text(&world).ends_with(&format!("\t{}\t-\n", today())));

            let mut rows = world.run.found().expect("found");
            rows[0].child_limit = true;
            world.run.save_found(&rows).expect("save");
            world.forge.script_refusal("add_child", failure, text);
            let again = lines(found(&named_issue));
            assert_eq!(again.len(), 2, "{again:?}");
            assert!(!world.run.found().expect("found")[0].child_limit);
            assert_eq!(marked(&world, kind, &five), 0);
            assert_eq!(world.run.waiting().expect("waiting").len(), 0);
        }
    }

    /// An issue whose parent is not the epic is still not adopted: the line
    /// says why, and nothing is marked.
    fn an_issue_with_another_parent_is_not_adopted(kind: ForgeKind) {
        let world = world(kind);
        let five = issue(kind, 5);
        world
            .forge
            .state()
            .issues
            .get_mut(&five)
            .expect("issue")
            .parent = Some("another epic".to_owned());
        let printed = lines(found(&on_a_child(&world, kind)));
        let line = format!("differs\ts2\t{five}\tnot adopted: another parent: ");
        assert!(
            printed.iter().any(|printed| printed.starts_with(&line)),
            "{printed:?}"
        );
        assert_eq!(marked(&world, kind, &five), 0);
        assert_eq!(world.run.waiting().expect("waiting").len(), 0);
    }

    /// Acceptances 7 and 8: a timeout, or a refusal of another kind whatever
    /// its text says, leaves `adopt` at `-`, asks nothing, and the next
    /// checkpoint adopts the issue.
    fn a_passing_failure_is_tried_again(kind: ForgeKind) {
        for (failure, text) in [
            (FailureKind::Timeout, "timed out"),
            (
                FailureKind::Rejected,
                "the epic is at its limit of children",
            ),
        ] {
            let world = world(kind);
            world.forge.script_refusal("add_child", failure, text);
            let bug = args(&world, kind, "A leak");
            let printed = lines(found(&bug));
            let filed = named(&printed[0]);
            assert_eq!(printed.len(), 3, "{printed:?}");
            assert!(
                printed[2].starts_with(&format!("differs\ts2\t{filed}\tnot adopted: ")),
                "{printed:?}"
            );
            assert!(printed[2].ends_with(text), "{printed:?}");
            assert!(!world.run.found().expect("found")[0].child_limit);
            assert!(found_text(&world).ends_with(&format!("\t{}\t-\n", today())));
            assert_eq!(world.run.waiting().expect("waiting").len(), 0);
            assert_eq!(marked(&world, kind, &filed), 0);
            let synced = block_on(sync_children(world.dyn_forge(), &world.run)).expect("sync");
            assert!(synced.contains(&format!("adopted {filed}")), "{synced:?}");
            assert_eq!(world.run.waiting().expect("waiting").len(), 0);
        }
    }

    fn every_case(kind: ForgeKind) {
        files_a_bug_with_its_columns(kind);
        refuses_before_filing(kind);
        a_retry_comments_on_its_own_issue(kind);
        comments_on_a_named_issue(kind);
        an_open_issue_with_the_title_gets_a_comment(kind);
        a_marked_issue_is_found_whatever_its_title(kind);
        at_the_child_limit(kind);
        an_issue_already_a_child_is_adopted(kind);
        an_issue_with_another_parent_is_not_adopted(kind);
        a_passing_failure_is_tried_again(kind);
    }

    #[test]
    fn found_under_protocol_two_on_github() {
        every_case(ForgeKind::GitHub);
    }

    #[test]
    fn found_under_protocol_two_on_gitlab() {
        every_case(ForgeKind::GitLab);
    }

    /// Acceptance 3 of #9773: a `found --kind person` cut short right after
    /// its step was saved holds its steps, and its retry restores the row.
    #[test]
    fn a_person_find_cut_short_keeps_its_holds() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let world = world(kind);
            let mut person = args(&world, kind, "Decide it");
            person.kind = "person".to_owned();
            person.against = Some("none".to_owned());
            person.name = Some("decide".to_owned());
            person.holds = Some("s2".to_owned());
            person.blocked_by = Some("s2".to_owned());
            assert!(found(&person).is_err());
            person.blocked_by = Some("s2:agreed".to_owned());
            found(&person).expect_err("agreement waits for s2 too");
            let mut table = world.run.table().expect("table");
            table.get_mut("s4").expect("s4").blocked_by = vec!["s2:agreed".to_owned()];
            world.run.save_table(&table).expect("s4 waits");
            person.blocked_by = Some("s4".to_owned());
            found(&person).expect_err("s4 waits for s2");
            assert_eq!(world.run.table().expect("table").steps.len(), 4);
            assert_eq!(world.forge.state().issues.len(), 5, "nothing is filed");
            person.blocked_by = Some("s7:agreed".to_owned());
            lines(found(&person));
            // The step's own blockers count on a retry that names none.
            person.blocked_by = None;
            person.holds = Some("s7".to_owned());
            found(&person).expect_err("decide waits for s7");
            // So do they on a retry that names no step.
            let issue = world.run.table().expect("table");
            let issue = issue.get("decide").expect("step").issue.clone();
            let issue = issue.expect("issue");
            let number = issue.rsplit('#').next().and_then(|n| n.parse().ok());
            let comments = || world.forge.state().issues[&issue].comments.len();
            let posted = comments();
            person.name = None;
            for issue in [None, number] {
                person.issue = issue;
                let why = found(&person).expect_err("decide waits for s7");
                assert!(why.contains("`--holds` names `s7`"), "{why}");
            }
            assert_eq!(comments(), posted, "nothing is posted");
            person.issue = None;
            person.name = Some("decide".to_owned());
            person.holds = Some("s2".to_owned());
            std::fs::remove_file(world.run.dir.join("waiting.tsv")).expect("cut");
            std::fs::remove_file(world.run.dir.join("steps/s2/log.md")).expect("cut log");
            let table = world.run.table().expect("table");
            assert!(scheduler::held(&table, &[]).contains("s2"));

            assert_eq!(lines(found(&person))[1], "already\tdecide\ttodo");
            lines(found(&person));
            let rows = world.run.waiting().expect("waiting");
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].holds, ["s2"]);
            let log = std::fs::read_to_string(world.run.dir.join("steps/s2/log.md")).expect("log");
            assert_eq!(log.matches("held for decide: ").count(), 1);
        }
    }

    /// #9773: a retry under way while `waiting-check` completes the person
    /// step puts back no row, so its dependents go on.
    #[test]
    fn a_retry_racing_with_the_persons_completion_holds_nothing() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let world = world(kind);
            let mut person = args(&world, kind, "Decide it");
            person.kind = "person".to_owned();
            person.against = Some("none".to_owned());
            person.name = Some("decide".to_owned());
            person.holds = Some("s2".to_owned());
            let filed = named(&lines(found(&person))[0]);
            let (forge, dir) = (world.forge.clone(), world.run.dir.clone());
            let completes = CallHook(Box::new(move || {
                forge.state().issues.get_mut(&filed).expect("issue").open = false;
                let checked = std::thread::spawn(move || {
                    let run = Run::open(&dir).expect("run");
                    block_on(check_waiting(&*forge, &run)).expect("check")
                });
                let printed = checked.join().expect("checked");
                assert_eq!(printed[0], "settled person decide closed s2");
            }));
            let mut state = world.forge.state();
            state.before.insert("post_comment".to_owned(), completes);
            drop(state);
            std::fs::write(&person.body_file, "Decide it now.\n").expect("body");
            assert_eq!(lines(found(&person))[1], "already\tdecide\tdone");
            assert_eq!(world.run.waiting().expect("waiting").len(), 0);
            let table = world.run.table().expect("table");
            assert!(!scheduler::held(&table, &[]).contains("s2"));
        }
    }
}
