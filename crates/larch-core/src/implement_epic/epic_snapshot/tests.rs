#[cfg(test)]
mod epic_snapshot_tests {
    use super::super::{
        map::{Answer, By, Drawn, Interface, Judged, Kind, Linked, Map, Requirement, inventory},
        *,
    };
    use crate::{
        AuditIssue, AuditSnapshot, AuditSource, audit_snapshot_sha256, diagnose_audit_ledger,
        implement_epic::{
            epic_check::{left_due, left_harms},
            landed::{How, Paths},
            resolution::carrying::found_late,
            sorting::record::{is_in_one_file, is_on},
            table::StepKind,
        },
        review_engine::{
            checked::Verdict as Checked,
            ledger::{
                At, Kind as Why, Ledger, Status, Violation,
                tests::ledger_tests::{covered, each_line, excluded},
            },
            left,
            localizing::Audience,
            record,
            repairs::{Due, Fix, Shown},
            settled::{Condition, Said, Settled},
            subject::{Assignment, ClaimId, Evidence, EvidenceKind, Obligation, Party, Severity},
            verdict::{Grade, Side, Verdict},
        },
    };

    /// What makes a map wrong.
    type Harm = fn(&mut Map);

    const EPIC: &str = "a/app#1";
    const APP: &str = "a~app@main";
    const LIB: &str = "a~lib@main";

    fn commit(number: usize) -> Commit {
        Commit::new(&format!("{number:040}")).expect("a commit")
    }

    fn path(text: &str) -> TreePath {
        TreePath::new(text).expect("a path")
    }

    fn landing(pr: &str, step: &str, number: usize) -> Landing {
        Landing {
            pr: pr.to_owned(),
            step: step.to_owned(),
            branch: "main".to_owned(),
            how: How::Squash,
            reviewed: None,
            head: None,
            before: Some(commit(number).as_str().to_owned()),
            last: Some(commit(number + 1).as_str().to_owned()),
            sure: Sure::Attributed,
            within: None,
            identity: Some("1".to_owned()),
            undo: None,
            paths: Paths::default(),
            text: None,
            left: Vec::new(),
        }
    }

    fn files(names: &[(&str, usize)]) -> Vec<FileChange> {
        let file = |(name, lines): &(&str, usize)| FileChange {
            path: (*name).to_owned(),
            lines: vec!["+x".to_owned(); *lines],
            ..FileChange::default()
        };
        names.iter().map(file).collect()
    }

    fn change(landing: &Landing, child: &str, text: &str, names: &[(&str, usize)]) -> Change {
        let landed = Landed::default();
        Change::with((&landed, landing), child, text, &files(names)).expect("a change")
    }

    fn child(name: &str, step: &str) -> Child {
        Child {
            name: name.to_owned(),
            steps: vec![step.to_owned()],
        }
    }

    fn source(role: Role, reference: &str, body: &str) -> Source {
        Source::new(
            role,
            reference,
            "https://forge.test/1",
            "Title",
            body.to_owned(),
        )
    }

    /// #10638: Claude Code refuses to read a path with a digit after a `~`.
    #[test]
    fn a_reviewer_can_read_every_tree_source_and_patch_by_its_name() {
        let of_trees = |project| ["main", "release/3.x", "3.x"].map(|it| tree_name(project, it));
        let file = |it: &str| source(Role::Child, it, "").file();
        let patch = |it: &str| change(&landing(it, "s1", 1), "a/app#2", "", &[]).patch();
        let kinds: [Vec<String>; 4] = [
            ["acme/3d", "acme/_3d", "3m/7/9lives", "3m/79lives"]
                .into_iter()
                .flat_map(of_trees)
                .collect(),
            // Of GitHub, then of GitLab with an epic of a group.
            vec![file("acme/3d#1"), file("acme/3d#12"), file("acme/3d-1#2")],
            vec![file("3m/7/9lives#1"), file("3m/7&1"), file("3m&71")],
            vec![patch("acme/3d#1"), patch("3m/7/9lives!1"), patch("3m/7!91")],
        ];
        for names in kinds {
            for name in &names {
                let refused = |part: &str| part.starts_with(|c: char| c.is_ascii_digit());
                assert!(!name.split('~').skip(1).any(refused), "{name}");
                assert!(!name.contains('/'), "{name}");
            }
            let different: BTreeSet<&String> = names.iter().collect();
            assert_eq!(different.len(), names.len(), "{names:?}");
        }
    }

    /// #10719: whoever examines a merge that nobody read is told which change it is.
    #[test]
    fn a_merge_that_nobody_read_says_where_it_is() {
        let mut landed = landing("a/app#12", "s2", 5);
        landed.head = Some(commit(8).as_str().to_owned());
        landed.left = vec!["unread:q3".to_owned(), "capped:2".to_owned()];
        let items = carried_by(&landed, &StateTable::default()).expect("items");
        let facts = |at: usize| items[at].what.facts().join("\n");
        assert_eq!(
            items[0].id,
            item_id(&["s2", "unread:q3", "a/app#12"]).expect("id")
        );
        for told in [
            "unread:q3",
            "a/app#12",
            landed.head.as_deref().expect("a head"),
            landed.last.as_deref().expect("a commit"),
            "nobody is on record as having read it",
        ] {
            assert!(facts(0).contains(told), "{told}: {}", facts(0));
        }
        assert_eq!(facts(1), "capped:2");
        // Another PR of the step has an item of its own.
        landed.pr = "a/app#13".to_owned();
        let other = carried_by(&landed, &StateTable::default()).expect("items");
        assert_ne!(items[0].id, other[0].id);
        assert_eq!(items[1].id, other[1].id);
    }

    /// What was settled alone is told with its place and its decisions, and nothing is told
    /// by a number that the record of what the review left tells in words.
    #[test]
    fn what_was_settled_alone_says_what_it_is() {
        let mut landed = landing("a/app#12", "s2", 5);
        landed.left = ["alone:1", "capped:2", "disputed:review", "remainder:r:1"]
            .map(str::to_owned)
            .to_vec();
        let mut row = Step::new("s2", StepKind::Issue, Some("a/app#3"));
        row.mr = vec!["a/app#12".to_owned()];
        let asked = ("Is the cache in scope?", "No", "the issue leaves it out");
        let of = deciding::of_question("q5", &[]);
        row.note = deciding::entry(std::iter::empty(), &of, asked).expect("an entry");
        let mut table = StateTable {
            steps: vec![row.clone()],
            ..StateTable::default()
        };
        let items = carried_by(&landed, &table).expect("items");
        assert_eq!(items.len(), 1, "{items:?}");
        assert_eq!(items[0].id, item_id(&["s2", "alone:1"]).expect("id"));
        let told = items[0].what.facts().join("\n");
        for word in [
            "a/app#12",
            asked.0,
            asked.1,
            asked.2,
            "this item holds unless",
        ] {
            assert!(told.contains(word), "{word}: {told}");
        }
        // A question that another step had too can have its words.
        let of = deciding::of_question("q5", &["s2".to_owned(), "s3".to_owned()]);
        row.note = deciding::entry(std::iter::empty(), &of, asked).expect("an entry");
        table.steps = vec![row];
        let items = carried_by(&landed, &table).expect("items");
        assert!(is_kept_private(&items[0].id));
        table.steps[0].note.clear();
        let items = carried_by(&landed, &table).expect("items");
        assert!(items[0].what.facts()[0].contains("no record tells which"));
        // Without that record the numbers are all there is.
        landed.left.pop();
        let items = carried_by(&landed, &table).expect("items");
        assert_eq!(items.len(), 3);
    }

    /// Three children in two projects.
    fn gathered() -> Gathered {
        let mut second = landing("a/app#12", "s2", 5);
        second.sure = Sure::Partly("a commit is missing".to_owned());
        second.left = vec!["unread:q3".to_owned()];
        Gathered {
            sources: vec![
                source(
                    Role::Epic,
                    EPIC,
                    "What.\n\n## Exit\n\n1. All of it.\n2. Fast.\n\n---\n",
                ),
                source(Role::Child, "a/app#2", "## Acceptance\n\n1. One.\n"),
                source(Role::Child, "a/app#3", "Only prose.\n"),
                source(
                    Role::Child,
                    "a/lib#4",
                    "## Acceptance criteria\n- [ ] Lib.\n",
                ),
                source(Role::Reference, "a/app#9", "Something else."),
            ],
            children: vec![
                child("a/app#2", "s1"),
                child("a/app#3", "s2"),
                child("a/lib#4", "s3"),
            ],
            changes: vec![
                change(
                    &landing("a/app#11", "s1", 1),
                    "a/app#2",
                    "Title\n\n## Changed interfaces\n\n- `run` takes `--x`\n",
                    &[("src/a.rs", 30), ("src/b.rs", 5)],
                ),
                change(&second, "a/app#3", "Title\n\n", &[("src/a.rs", 2)]),
                change(
                    &landing("a/lib#11", "s3", 1),
                    "a/lib#4",
                    "",
                    &[("lib.go", 3)],
                ),
            ],
            carried: carried_by(&second, &StateTable::default()).expect("items"),
            leaves: Vec::new(),
        }
    }

    fn snapshot() -> Snapshot {
        let gathered = gathered();
        let pinned = |project: &str| Pinned {
            project: project.to_owned(),
            branch: "main".to_owned(),
            start: commit(1),
            head: commit(9),
        };
        Snapshot {
            place: place(EPIC, 1),
            forge: "github".to_owned(),
            host: "github.com".to_owned(),
            revisions: vec![pinned("a/app"), pinned("a/lib")],
            criteria: criteria(&gathered.sources),
            collected: Collected {
                children: 3,
                named: 1,
            },
            gathered,
            earlier: Vec::new(),
            left_out: Vec::new(),
            later: Vec::new(),
            told: Vec::new(),
            touches: Vec::new(),
            closed: Vec::new(),
            missing: Vec::new(),
        }
    }

    fn id_of(snapshot: &Snapshot) -> Digest {
        Digest::of(&record::write(snapshot).expect("a snapshot"))
    }

    fn found<T>(one: T) -> Answer<T> {
        Answer::Found(vec![one])
    }

    /// Each obligation is met by `a.rs`, and no test shows it.
    fn examine(ledger: &mut Ledger) {
        for entry in &mut ledger.obligations {
            entry.status = Status::Gap;
            entry.read_at = found(At {
                project: "a/app".to_owned(),
                revision: commit(9).to_string(),
            });
            entry.code_evidence = found("a~app@main/src/a.rs:3-9: it is kept".to_owned());
            entry.test_evidence = Answer::None("there is none".to_owned());
            entry.reason = "no test shows it".to_owned();
        }
    }

    /// Every question of `snapshot` answered, in two areas.
    fn judged(snapshot: &Snapshot) -> Judged {
        let id = id_of(snapshot);
        let mut judged = Judged::open(snapshot, &id);
        examine(&mut judged.ledger);
        let known: Vec<String> = judged
            .ledger
            .coverage
            .iter()
            .map(|it| it.items.clone())
            .collect();
        for item in inventory(snapshot, id.as_str()).items() {
            if !known.contains(&item.id) {
                let record = excluded(&item.id, Why::Context);
                judged.ledger.coverage.push(record);
            }
        }
        // The issue that lists no criterion demands something all the same.
        judged
            .ledger
            .coverage
            .retain(|it| it.items != "a/app#3:title");
        judged
            .ledger
            .coverage
            .push(covered("a/app#3:title", &["prose"]));
        let mut prose = judged.ledger.obligations[0].clone();
        "prose".clone_into(&mut prose.id);
        judged.ledger.obligations.push(prose);
        judged.interfaces = found(Interface {
            name: "run".to_owned(),
            kind: Kind::Command,
            producers: found(path("a~app@main/src/a.rs")),
            consumers: found(path("a~lib@main/lib.go")),
            said: vec!["a/app#11:interface:1".to_owned()],
        });
        let area = |name: &str, tree: &str| Drawn {
            name: Assignment::new(name).expect("a name"),
            title: name.to_owned(),
            within: vec![tree.to_owned()],
        };
        judged.areas = vec![area("app", APP), area("lib", LIB)];
        judged
    }

    #[test]
    fn criteria_are_the_items_of_their_lists() {
        let body = "\
Intro
## Exit criteria (all)
Before the list.

1. First,
   on two lines.

   And a paragraph.
2) Second
```
3. code
```
- a bullet
  - nested

After the list.

### By the way
* under a smaller heading
## Not this
- no
## Exiting
- no
";
        let epic = source(Role::Epic, EPIC, body);
        let found = criteria(std::slice::from_ref(&epic));
        let told: Vec<(&str, [usize; 2])> =
            found.iter().map(|it| (it.id.as_str(), it.lines)).collect();
        assert_eq!(
            told,
            [
                ("a/app#1:exit:1", [5, 8]),
                ("a/app#1:exit:2", [9, 12]),
                ("a/app#1:exit:3", [13, 14]),
                ("a/app#1:exit:4", [19, 19]),
            ]
        );
        let of = |role, body: &str| -> Vec<String> {
            let all = criteria(&[source(role, "a/app#2", body)]);
            all.into_iter().map(|it| it.id).collect()
        };
        assert_eq!(
            of(Role::Child, "# Acceptance\n- x\n"),
            ["a/app#2:acceptance:1"]
        );
        assert_eq!(of(Role::Epic, "## Acceptance\n- x\n"), ["a/app#2:exit:1"]);
        assert_eq!(
            of(Role::Child, "## Acceptance\nProse.\n"),
            ["a/app#2:whole"]
        );
        assert_eq!(of(Role::Child, ""), ["a/app#2:whole"]);
        // Each list counts, also one further in than the last.
        let two = "## Acceptance\n- x\n\nAnd:\n\n  - y\n    - nested\n  - z\n";
        assert_eq!(of(Role::Child, two).len(), 3);
        assert_eq!(of(Role::Reference, "## Acceptance\n- x\n"), [""; 0]);
    }

    #[test]
    fn only_the_prose_of_a_text_names_issues() {
        let text = "See #4 and `#5`, a ` b/lib#6.\n```\n#7\n```\nThen a/app#4.";
        let of = |text: &str, group| named_in(text, &["a/app"], group, "gl.test");
        assert_eq!(of(text, None), ["a/app#4", "b/lib#6"]);
        let text = "Of &3 and (g/sub&4), `&5`, 2>&1, https://gl.test/groups/g/-/epics/6.";
        assert_eq!(of(text, None), ["g&6"]);
        assert_eq!(of(text, Some("g")), ["g&6", "g&3", "g/sub&4"]);
        let text = "Of https://GL.test/g/p/-/work_items/5#note_1, a/.github#6 and ../docs#7.";
        assert_eq!(of(text, Some("g")), ["g/p#5", "a/.github#6"]);
        // What follows an issue's number in its address is no other issue, and a
        // project's path can hold a word that pages have.
        for (text, expected) in [
            ("https://gl.test/b/lib/issues/5#123.", &["b/lib#5"][..]),
            (
                "https://gl.test/b/lib/-/issues/5?a=1#7, #8",
                &["b/lib#5", "a/app#8"],
            ),
            (
                "https://gl.test/g/epics/26/-/work_items/5",
                &["g/epics/26#5"],
            ),
            (
                "https://gl.test/A/App/issues/5,https://gl.test/b/lib/issues/6",
                &["a/app#5", "b/lib#6"],
            ),
            ("[it](/groups/team/-/epics/7) of #8", &["a/app#8", "team&7"]),
            (
                "https://gl.test/b/lib/issues/new and https://gl.test/b/lib/pull/7#3",
                &[],
            ),
        ] {
            assert_eq!(of(text, Some("g")), expected, "{text}");
        }
        // On GitLab a project of the same group goes by its own name.
        let text = "Of lib#5, step#3 and lib#5; not `no#1` or x#0.";
        assert_eq!(of(text, Some("g/sub")), ["g/sub/lib#5", "g/sub/step#3"]);
        assert_eq!(of(text, None), [""; 0]);
    }

    /// A record from before a repository moved compares with new ones, and what was
    /// read is not touched.
    #[test]
    fn a_record_is_read_under_the_present_names() {
        let mut old = snapshot();
        let body = "## Acceptance\n\n1. As a/app#9 says.\n".to_owned();
        old.gathered.sources[1] = Source::new(Role::Child, "a/app#2", "", "Title", body);
        old.criteria = criteria(&old.gathered.sources);
        let told = "As a/app#9 says.";
        told.clone_into(&mut old.gathered.changes[0].description);
        let moves = [("a/app", "b/mid"), ("b/mid", "b/new")];
        let moves = moves.map(|(from, to)| (from.to_owned(), to.to_owned()));
        let now = renamed(&old, &moves).expect("a snapshot");
        record::write(&now).expect("a whole one");
        assert_eq!(now.place, place("b/new#1", 1));
        assert_eq!(now.revisions[0].tree(), "b~new@main");
        assert_eq!(now.revisions[1], old.revisions[1]);
        assert_eq!(now.gathered.changes[0].pr, "b/new#11");
        assert_eq!(now.gathered.changes[0].description, told);
        let first = now.paths().into_keys().next().cloned();
        assert_eq!(first, Some(path("a~lib@main/lib.go")));
        let bodies = |it: &Snapshot| -> Vec<String> {
            let all = it.gathered.sources.iter();
            all.map(|it| it.body.clone()).collect()
        };
        assert_eq!(bodies(&now), bodies(&old));
        assert_eq!(renamed(&now, &moves).expect("again"), now);
        // An interface can have a project's name, and keeps it.
        let one = Interface {
            name: "a/app".to_owned(),
            kind: Kind::Api,
            producers: found(path("a~app@main/x")),
            consumers: Answer::None("nobody".to_owned()),
            said: vec!["a/app#11:interface:1".to_owned()],
        };
        let now = renamed(&one, &moves).expect("an interface");
        assert_eq!(now.name, one.name);
        assert_eq!(now.producers, found(path("b~new@main/x")));
        assert_eq!(now.said, ["b/new#11:interface:1"]);
    }

    /// An issue of another forge keeps its host: one of the same name here is
    /// another issue.
    #[test]
    fn an_issue_of_another_forge_is_named_by_its_page() {
        let pages = [
            "https://other.test/a/app/issues/4",
            "https://other.test/groups/g/-/epics/6",
        ];
        let text = format!("See [it]({}), {}. And #4.", pages[0], pages[1]);
        let named = named_in(&text, &["a/app"], Some("g"), "gl.test");
        assert_eq!(named, [pages[0], pages[1], "a/app#4"]);
        let page = |host: &str| format!("https://{host}/g/p/-/issues/5");
        for (at, host, is_here) in [
            ("gl.test:8443", "gl.test:8443", true),
            ("gl.test:443", "gl.test", true),
            ("GL.test:08443", "gl.test:8443", true),
            ("www.github.com", "github.com", true),
            ("www.gl.test", "gl.test", false),
            ("gl.test:8443", "gl.test", false),
        ] {
            let page = page(at);
            let expected = if is_here { "g/p#5" } else { &page };
            assert_eq!(named_in(&page, &[], None, host), [expected], "{at}");
        }
        assert!(pages.iter().all(|it| is_source(it) && is_elsewhere(it)));
        assert!(!is_group_epic("https://other.test/a&5/b/issues/4"));
        assert!(is_source("a/.github#6") && !is_elsewhere("a/.github#6"));
        assert!(
            !["a#1", "../a#1", "a/b#0", "a/b", "a/b#x"]
                .iter()
                .any(|it| is_source(it))
        );
    }

    /// Acceptance 6: one id for the same, another for a changed source, and a lost
    /// source is refused.
    #[test]
    fn the_id_is_that_of_all_that_was_read() {
        let whole = snapshot();
        assert_eq!(id_of(&whole), id_of(&snapshot()));
        let text = record::write(&whole).expect("text");
        // It is read back from its text alone.
        let read = record::read(Snapshot::KIND, Some(&text), &place(EPIC, 1));
        assert_eq!(read, Ok(Some(whole.clone())));

        let mut other = whole.clone();
        let body = "## Acceptance\n\n1. One, and more.\n".to_owned();
        other.gathered.sources[1] = Source::new(Role::Child, "a/app#2", "", "Title", body);
        assert!(record::write(&other).is_err(), "criteria of another text");
        other.criteria = criteria(&other.gathered.sources);
        assert_ne!(id_of(&other), id_of(&whole));

        let lose = |lost: usize| {
            let mut less = whole.clone();
            less.gathered.sources.remove(lost);
            less.criteria = criteria(&less.gathered.sources);
            less
        };
        for lost in 0..whole.gathered.sources.len() {
            assert!(record::write(&lose(lost)).is_err(), "{lost}");
        }
        // Named as missing, it is there, and never complete.
        let mut less = lose(4);
        less.missing.push(Missing {
            what: "a/app#9".to_owned(),
            why: "not found".to_owned(),
        });
        record::write(&less).expect("an incomplete one");
        assert!(!less.is_complete());

        let damaged = text.replace("Only prose.", "Other prose.");
        assert!(record::read::<Snapshot>("it", Some(&damaged), &place(EPIC, 1)).is_err());
        let mut unpinned = whole;
        unpinned.revisions.pop();
        let why = record::write(&unpinned).expect_err("a branch without a commit");
        assert!(why.contains("a/lib#11"), "{why}");
    }

    /// Acceptance 1: every path, criterion and carried item once; a removed or
    /// doubled one is refused.
    #[test]
    fn the_map_has_everything_once() {
        let snapshot = snapshot();
        let id = id_of(&snapshot);
        let map = Map::of(&snapshot, &id, judged(&snapshot)).expect("a map");
        let text = record::write(&map).expect("text");
        let read = record::read(Map::KIND, Some(&text), &place(EPIC, 1));
        assert_eq!(read, Ok(Some(map.clone())));
        let [app, lib] = map.areas.as_slice() else {
            panic!("two areas");
        };
        assert_eq!(
            app.paths,
            [path("a~app@main/src/a.rs"), path("a~app@main/src/b.rs")]
        );
        assert_eq!(lib.paths, [path("a~lib@main/lib.go")]);
        // The interface between them is in both.
        assert_eq!(
            (&app.interfaces, &lib.interfaces),
            (&vec!["run".to_owned()], &app.interfaces)
        );
        assert_eq!(app.carried[0].as_str(), "s2.unread-q3.a-app-12");
        assert_eq!(map.unsure[0].pr, "a/app#12");
        let row = &map.requirements[0];
        assert_eq!((row.id.as_str(), row.by), ("a-app-1-exit-1", By::Judgment));
        assert_eq!(row.criteria, ["a/app#1:exit:1"]);
        assert_eq!(row.sources, ["a/app#1:body:5"]);
        // Both of these changed the file.
        assert_eq!(row.children, ["a/app#2", "a/app#3"]);
        assert_eq!(row.paths, [path("a~app@main/src/a.rs")]);
        assert_eq!(row.interfaces, ["run"]);
        let own = Linked {
            item: ItemId::new("s2.unread-q3.a-app-12").expect("an id"),
            by: By::Program,
        };
        assert_eq!(row.carried, [own]);
        assert_eq!(row.areas, [Assignment::new("app").expect("a name")]);
        assert_eq!(app.obligations.len(), map.ledger.obligations.len());
        let last = map.requirements.last().expect("prose");
        assert_eq!(
            (last.id.as_str(), last.criteria.as_slice()),
            ("prose", &["a/app#3:whole".to_owned()][..])
        );
        assert_eq!(last.children, ["a/app#2", "a/app#3"]);
        assert_eq!(map.children[2].changes, ["a/lib#11"]);

        let harms: [(&str, Harm); 18] = [
            ("obligation", |it| drop(it.requirements.remove(0))),
            ("obligation", |it| {
                it.requirements.push(it.requirements[0].clone());
            }),
            ("what belongs to it", |it| it.requirements[0].paths.clear()),
            ("obligation of area", |it| {
                drop(it.areas[0].obligations.pop());
            }),
            ("constraint=coverage", |it| drop(it.ledger.coverage.pop())),
            ("changed path", |it| drop(it.areas[0].paths.remove(1))),
            ("changed path", |it| {
                let one = it.areas[0].paths[0].clone();
                it.areas[1].paths.push(one);
            }),
            ("carried item", |it| it.carried.clear()),
            ("carried item", |it| it.areas[0].carried.clear()),
            ("children", |it| drop(it.children.remove(0))),
            ("children", |it| it.children[0].changes.clear()),
            ("uncertain", |it| it.unsure.clear()),
            ("leaves out run", |it| it.areas[1].interfaces.clear()),
            ("interface that a PR names", |it| {
                it.interfaces = Answer::None("none".to_owned());
            }),
            ("no child", |it| {
                it.requirements[0].said = found("s1".to_owned());
            }),
            ("no tree", |it| {
                let one = &mut it.ledger.obligations[0];
                one.test_evidence = found("b@main/x".to_owned());
            }),
            ("no tree", |it| {
                // Its project is not named.
                let one = &mut it.ledger.obligations[0];
                one.test_evidence = found("a~lib@main/lib.go".to_owned());
            }),
            ("is no `<tree>/<path>`", |it| {
                let one = &mut it.ledger.obligations[0];
                one.test_evidence = found("cargo test".to_owned());
            }),
        ];
        for (why, harm) in harms {
            let mut map = map.clone();
            harm(&mut map);
            let said = map.check(&snapshot, &id).expect_err(why);
            assert!(said.contains(why), "{why}: {said}");
        }
        assert!(map.check(&snapshot, &Digest::of("other")).is_err());

        let why = map.check_paths(&snapshot, |_| false);
        assert_eq!(why, Ok(()), "a path that the epic changed may be gone");
        let mut other = judged(&snapshot);
        // A child's own criterion: its child is known without a change.
        let mut entries = other.ledger.obligations.iter_mut();
        let own = entries.find(|it| it.id == "a-app-2-acceptance-1");
        own.expect("one").code_evidence = found("a~app@main/old.go".to_owned());
        let map = Map::of(&snapshot, &id, other).expect("a map");
        assert!(map.check_paths(&snapshot, |_| true).is_ok());
        let why = map
            .check_paths(&snapshot, |_| false)
            .expect_err("no such file");
        assert!(why.contains("old.go"), "{why}");
    }

    /// The questions name each criterion and each line that is only form. An
    /// obligation that nobody examined leaves the map incomplete, and a line that
    /// nobody judged is refused by name.
    #[test]
    fn what_nobody_judged_is_told() {
        let snapshot = snapshot();
        let id = id_of(&snapshot);
        let open = Judged::open(&snapshot, &id).ledger;
        assert_eq!(open, Judged::open(&snapshot, &id).ledger);
        assert!(
            open.obligations
                .iter()
                .all(|it| it.status == Status::Blocked)
        );
        assert!(open.coverage.iter().any(|it| it.excluded.is_some()));
        // Another status alone is no answer.
        let mut unread = Judged::open(&snapshot, &id);
        for (status, said) in [
            (Status::Blocked, Answer::Open),
            (Status::NotApplicable, Answer::Open),
            (
                Status::NotApplicable,
                Answer::None("it is of no project".to_owned()),
            ),
        ] {
            for entry in &mut unread.ledger.obligations {
                entry.status = status;
                entry.read_at = said.clone();
            }
            let why = Map::of(&snapshot, &id, unread.clone()).expect_err("unread");
            assert!(why.contains("entry=a-app-1-exit-1"), "{why}");
        }
        let mut lines = Judged::open(&snapshot, &id);
        examine(&mut lines.ledger);
        let why = Map::of(&snapshot, &id, lines).expect_err("open lines");
        assert!(why.contains("constraint=coverage uncovered="), "{why}");
        assert!(why.contains("a/app#1:title"), "{why}");

        // A criterion of which no line gives an obligation.
        let mut judged = judged(&snapshot);
        judged
            .ledger
            .coverage
            .retain(|it| it.items != "a/app#3:title");
        judged
            .ledger
            .coverage
            .push(excluded("a/app#3:title", Why::Context));
        judged.ledger.obligations.pop();
        let why = Map::of(&snapshot, &id, judged).expect_err("a criterion");
        assert!(why.contains("a/app#3:whole"), "{why}");
    }

    /// The program names the children that it can. For another, somebody says who
    /// answers, or that nobody does.
    #[test]
    fn an_obligation_without_a_known_child_is_asked_for() {
        let mut snapshot = snapshot();
        let row = snapshot
            .gathered
            .changes
            .iter_mut()
            .filter(|it| it.child != "a/app#3");
        row.for_each(|it| it.paths.clear());
        let id = id_of(&snapshot);
        let exit = "a-app-1-exit-2";
        let ask = |answer: Option<Answer<String>>| {
            let mut judged = judged(&snapshot);
            let mut entries = judged.ledger.obligations.iter_mut();
            let entry = entries.find(|it| it.id == exit).expect("the exit");
            entry.code_evidence = found("a~app@main/other.rs".to_owned());
            if let Some(answer) = answer {
                judged.children.insert(exit.to_owned(), answer);
            }
            Map::of(&snapshot, &id, judged)
        };
        let why = ask(None).expect_err("nobody");
        assert!(why.contains(exit), "{why}");
        ask(Some(Answer::None("it was there before".to_owned()))).expect("a reason");
        let map = ask(Some(found("a/app#3".to_owned()))).expect("a child");
        let row = map
            .requirements
            .iter()
            .find(|it| it.id == exit)
            .expect("a row");
        assert_eq!(
            (&row.children[..], row.said.all()),
            (&[][..], &["a/app#3".to_owned()][..])
        );
        // The link rests on the child that somebody named.
        let link = &row.carried[0];
        assert_eq!(
            (link.item.as_str(), link.by),
            ("s2.unread-q3.a-app-12", By::Judgment)
        );
    }

    /// A gap that names its obligation belongs to it. Whatever else the review of the
    /// epic left is asked for.
    #[test]
    fn what_the_last_cycle_left_is_linked() {
        let mut snapshot = snapshot();
        let party = Party::new("codex").expect("a name");
        let gap = |what: Option<Obligation>, assignment: &str| Gap {
            reviewer: party.clone(),
            assignment: Assignment::new(assignment).expect("a name"),
            what,
            why: "nobody took it".to_owned(),
        };
        let exit = "a-app-1-exit-2";
        let left = Left {
            place: place(EPIC, 1),
            revisions: Vec::new(),
            repairs: Vec::new(),
            disagreements: Vec::new(),
            open: Vec::new(),
            gaps: vec![
                gap(Some(Obligation::Requirement(exit.to_owned())), "one"),
                gap(None, "two"),
            ],
        };
        snapshot.gathered.carried = carried_from(&left).expect("items");
        let [named, whole] = snapshot.gathered.carried.clone().try_into().expect("two");
        let ask = |snapshot: &Snapshot, obligation: Option<&str>| {
            let mut judged = judged(snapshot);
            let mut entries = judged.ledger.obligations.iter_mut();
            let entry = entries.find(|it| it.id == exit).expect("the exit");
            entry.read_at = found(At {
                project: "a/lib".to_owned(),
                revision: commit(9).to_string(),
            });
            entry.code_evidence = found("a~lib@main/lib.go".to_owned());
            if let Some(name) = obligation {
                let said = found(name.to_owned());
                judged.about.insert(whole.id.to_string(), said);
                // It is somewhere else too, and stays where its own obligation is.
                let other = found("a-app-1-exit-1".to_owned());
                judged.about.insert(named.id.to_string(), other);
            }
            Map::of(snapshot, &id_of(snapshot), judged)
        };
        let why = ask(&snapshot, None).expect_err("nobody");
        assert!(why.contains(whole.id.as_str()), "{why}");
        assert!(!why.contains(named.id.as_str()), "{why}");
        let why = ask(&snapshot, Some("other")).expect_err("unknown");
        assert!(why.contains("`other` is no obligation"), "{why}");
        let map = ask(&snapshot, Some(exit)).expect("a map");
        let mut rows = map.requirements.iter();
        let row = rows.find(|it| it.id == exit).expect("a row");
        let links: Vec<_> = row.carried.iter().map(|it| (&it.item, it.by)).collect();
        assert_eq!(links, [(&named.id, By::Program), (&whole.id, By::Judgment)]);
        // Both are where that obligation is.
        assert_eq!(map.areas[1].carried, [named.id.clone(), whole.id.clone()]);
        // In the next cycle, somebody has put another exit above, and numbered anew.
        let was = snapshot.clone();
        for item in &mut snapshot.gathered.carried {
            item.bind(&was, &map);
        }
        assert_eq!(snapshot.gathered.carried[1].demands, None);
        let with = |exits: &str, child: &str| {
            let mut own = snapshot.clone();
            let body = format!("What.\n\n## Exit\n\n{exits}\n");
            own.gathered.sources[0] = source(Role::Epic, EPIC, &body);
            let body = format!("## Acceptance\n\n1. {child}\n");
            own.gathered.sources[1] = source(Role::Child, "a/app#2", &body);
            own.criteria = criteria(&own.gathered.sources);
            own
        };
        let later = with("1. New.\n2. All of it.\n3. Fast.", "One.");
        let next = ask(&later, Some(exit)).expect("a map");
        let is_named = |row: &&Requirement| {
            let mut links = row.carried.iter();
            links.any(|it| it.item == named.id && it.by == By::Program)
        };
        let rows: Vec<&str> = (next.requirements.iter().filter(is_named))
            .map(|it| it.id.as_str())
            .collect();
        assert_eq!(rows, ["a-app-1-exit-3"]);
        // The same words of another issue are another demand: somebody places it.
        // The gap still names what it was about only where that name has the same words.
        let gap = &later.gathered.carried[0];
        assert_eq!(gap.id, named.id);
        assert!(gap.names_same(&was, &map) && !gap.names_same(&later, &next));
        let why = ask(&with("1. All of it.\n2. Slow.", "Fast."), None).expect_err("nobody");
        assert!(why.contains(named.id.as_str()), "{why}");

        // Other names for the items leave a requirement of the same name alone.
        let mut map = map;
        let mut rows = map.requirements.iter_mut();
        let row = rows.find(|it| it.id == exit).expect("a row");
        row.id = whole.id.to_string();
        let new = |name: &str| ItemId::new(name).expect("an id");
        let renamed = [(named.id, new("carried-1")), (whole.id, new("carried-2"))];
        let own = map.clone().with_items(&renamed.into());
        let both = [new("carried-1"), new("carried-2")];
        assert_eq!(
            (&own.carried[..], &own.areas[1].carried[..]),
            (&both[..], &both[..])
        );
        let ids = |map: &Map| {
            map.requirements
                .iter()
                .map(|it| it.id.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(&own), ids(&map));
        assert!(own.about.contains_key("carried-2") && own.about.len() == map.about.len());
    }

    /// A proposal says all of its criterion, or that somebody has to.
    #[test]
    fn a_proposal_cuts_nothing_off() {
        let mut snapshot = snapshot();
        let long = "x".repeat(9_000);
        let body = format!("## Exit\n\n1. Refuse it\n   unless CI is green.\n2. {long}\n");
        snapshot.gathered.sources[0] = source(Role::Epic, EPIC, &body);
        snapshot.criteria = criteria(&snapshot.gathered.sources);
        let open = Judged::open(&snapshot, &id_of(&snapshot)).ledger;
        let said = |at: usize| open.obligations[at].requirement.as_str();
        assert_eq!(said(0), "Refuse it unless CI is green.");
        assert_eq!(said(1), "", "somebody has to write it");
    }

    /// The sources of `snapshot` as `/audit-epic` reads them.
    fn audited(snapshot: &Snapshot) -> AuditSnapshot {
        let named = |role: Role| match role {
            Role::Epic => ["epic", "epic"],
            Role::Child | Role::Earlier => ["leaf", "native"],
            Role::Control | Role::Reference => ["control", "control"],
        };
        let sources = snapshot.gathered.sources.iter();
        let sources: Vec<AuditSource> = (1..)
            .zip(sources)
            .map(|(number, source)| AuditSource {
                id: format!("{}:{number}", named(source.role)[0]),
                roles: vec![named(source.role)[1].to_owned()],
                issue: AuditIssue {
                    number,
                    id: number,
                    title: source.title.clone(),
                    body: source.body.clone(),
                    state: "open".to_owned(),
                    updated_at: "2026-08-11T12:00:00Z".to_owned(),
                    url: "https://github.com/a/app/issues/1".to_owned(),
                    reference: String::new(),
                },
            })
            .collect();
        AuditSnapshot {
            version: 1,
            repository: "a/app".to_owned(),
            default_branch: "main".to_owned(),
            audited_sha: commit(9).to_string(),
            epic: sources[0].issue.clone(),
            sources,
            historical_leaf_numbers: Vec::new(),
        }
    }

    /// Acceptance 5: `/audit-epic` and the map take and refuse the same ledgers.
    #[test]
    fn both_callers_give_a_ledger_the_same_outcome() {
        type Change = fn(&mut Ledger);
        let snapshot = snapshot();
        let id = id_of(&snapshot);
        let audit = audited(&snapshot);
        let changes: [(Option<&str>, Change); 10] = [
            (None, |_| {}),
            (Some("coverage"), |it| drop(it.coverage.pop())),
            (Some("coverage-record"), |it| {
                it.coverage[0].obligations.clear();
            }),
            (Some("unknown-obligation"), |it| {
                it.coverage[0].obligations.push("other".to_owned());
            }),
            (Some("duplicate-source-item"), |it| {
                it.coverage.push(it.coverage[0].clone());
            }),
            (Some("duplicate-entry-id"), |it| {
                it.obligations.push(it.obligations[0].clone());
            }),
            (Some("satisfied-evidence"), |it| {
                it.obligations[0].status = Status::Satisfied;
            }),
            (Some("snapshot-binding"), |it| it.snapshot_sha256.push('0')),
            // The epic's first criterion is all context.
            (Some("criterion-without-obligation"), |it| {
                let lost = it
                    .coverage
                    .iter_mut()
                    .find(|it| it.items.ends_with("1:body:5"));
                let lost = lost.expect("the criterion");
                *lost = excluded(&lost.items, Why::Context);
            }),
            (None, |it| {
                let one = &mut it.obligations[0];
                one.status = Status::Blocked;
                one.code_evidence = Answer::Open;
                one.test_evidence = Answer::Open;
            }),
        ];
        for (constraint, change) in changes {
            let mut own = each_line(&inventory(&snapshot, id.as_str()), id.as_str());
            examine(&mut own);
            let mut theirs = own.clone();
            theirs.snapshot_sha256 = audit_snapshot_sha256(&audit);
            for record in &mut theirs.coverage {
                let mut both = snapshot.gathered.sources.iter().zip(&audit.sources);
                let place = both.find_map(|(source, theirs)| {
                    let place = record.items.strip_prefix(&source.reference)?;
                    Some(format!("{}{place}", theirs.id))
                });
                record.items = place.expect("a source");
            }
            change(&mut own);
            change(&mut theirs);
            let own = Map::of(
                &snapshot,
                &id,
                Judged {
                    ledger: own,
                    ..judged(&snapshot)
                },
            );
            let theirs = diagnose_audit_ledger(&audit, &theirs);
            match (constraint, own, theirs) {
                (None, Ok(map), Ok(summary)) => assert_eq!(map.ledger.summary(), summary),
                (Some(name), Err(own), Err(Violation { constraint, .. })) => {
                    assert_eq!(constraint, name);
                    assert!(own.contains(&format!("constraint={name}")), "{own}");
                }
                (name, own, theirs) => panic!("{name:?}: {own:?} {theirs:?}"),
            }
        }
    }

    /// An interface is also where the side lies that nobody changed.
    #[test]
    fn an_unchanged_consumer_puts_an_interface_in_its_area() {
        let snapshot = snapshot();
        let id = id_of(&snapshot);
        let mut judged = judged(&snapshot);
        let Answer::Found(interfaces) = &mut judged.interfaces else {
            panic!("an interface");
        };
        interfaces[0].consumers = found(path("a~lib@main/old.go"));
        let mut map = Map::of(&snapshot, &id, judged).expect("a map");
        assert_eq!(map.areas[1].interfaces, ["run"]);
        map.areas[1].interfaces.clear();
        let why = map.check(&snapshot, &id).expect_err("left out");
        assert!(why.contains("leaves out run"), "{why}");
    }

    /// Two projects, and the larger is parted off: it has its paths.
    #[test]
    fn a_project_that_is_parted_off_keeps_its_paths() {
        let mut two = snapshot();
        let one = |pr: &str, step: &str, child: &str, file: &str, lines: usize| {
            change(&landing(pr, step, 1), child, "", &[(file, lines)])
        };
        two.gathered.changes = vec![
            one("a/app#11", "s1", "a/app#2", "src/a.rs", 2_000),
            one("a/lib#11", "s3", "a/lib#4", "lib.go", 3_000),
        ];
        let mut open = judged(&two);
        open.interfaces = Answer::None("no PR names one".to_owned());
        open.areas = Judged::open(&two, &id_of(&two)).areas;
        let map = Map::of(&two, &id_of(&two), open).expect("a map");
        let paths: Vec<&[TreePath]> = map.areas.iter().map(|it| it.paths.as_slice()).collect();
        assert_eq!(
            paths,
            [[path("a~app@main/src/a.rs")], [path("a~lib@main/lib.go")]]
        );
    }

    /// A child that an earlier cycle read can answer a criterion of the epic's end.
    #[test]
    fn an_earlier_child_can_answer() {
        let mut snapshot = snapshot();
        let mut judged = judged(&snapshot);
        let first = judged.ledger.obligations[0].id.clone();
        judged.children.insert(first, found("a/old#8".to_owned()));
        let why = Map::of(&snapshot, &id_of(&snapshot), judged.clone()).expect_err("unknown");
        assert!(why.contains("no child"), "{why}");
        snapshot.earlier.push(child("a/old#8", "s0"));
        judged.ledger.snapshot_sha256 = id_of(&snapshot).to_string();
        let map = Map::of(&snapshot, &id_of(&snapshot), judged).expect("a map");
        assert_eq!(map.children.len(), 3, "it is not read anew");
        snapshot.earlier.push(child("a/app#2", "s1"));
        assert!(record::write(&snapshot).is_err(), "there twice");
    }

    #[test]
    fn an_interface_that_a_pr_names_can_be_none() {
        let snapshot = snapshot();
        let mut judged = judged(&snapshot);
        judged.interfaces = Answer::None("the flag was there".to_owned());
        let named = "a/app#11:interface:1".to_owned();
        judged.no_interface.insert(named.clone(), " ".to_owned());
        let id = id_of(&snapshot);
        assert!(
            Map::of(&snapshot, &id, judged.clone()).is_err(),
            "no reason"
        );
        judged.no_interface.insert(named, "it was there".to_owned());
        Map::of(&snapshot, &id, judged).expect("a map");
    }

    /// Acceptance 5: a small epic is one area; a large one is parted where most of
    /// it is, never into more than six.
    #[test]
    fn the_areas_proposed_go_by_what_changed() {
        let mut small = snapshot();
        small.revisions.pop();
        small.gathered.changes = vec![change(
            &landing("a/app#11", "s1", 1),
            "a/app#2",
            "",
            &[("a.txt", 20), ("dir/b.txt", 20)],
        )];
        let areas = Judged::open(&small, &id_of(&small)).areas;
        assert_eq!(
            (areas.len(), areas[0].within.as_slice()),
            (1, &[APP.to_owned()][..])
        );

        let names = [
            ("src/a/x.rs", 900),
            ("src/a/y.rs", 900),
            ("src/b/x.rs", 1_500),
            ("docs/z.md", 100),
        ];
        let mut large = snapshot();
        let one = change(&landing("a/app#11", "s1", 1), "a/app#2", "", &names);
        large.gathered.changes[0] = one;
        let areas = Judged::open(&large, &id_of(&large)).areas;
        let drawn: Vec<&str> = areas[1..].iter().map(|it| it.within[0].as_str()).collect();
        assert_eq!(areas[0].within, [APP, LIB]);
        let app = ["", "/src", "/src/a", "/src/a/x.rs", "/src/b"].map(|it| format!("{APP}{it}"));
        assert_eq!(drawn, app);
        let many: Vec<(String, usize)> = (0..9).map(|at| (format!("d{at}/x"), 9_000)).collect();
        let many: Vec<(&str, usize)> = many
            .iter()
            .map(|(name, lines)| (name.as_str(), *lines))
            .collect();
        large.gathered.changes[0] = change(&landing("a/app#11", "s1", 1), "a/app#2", "", &many);
        let mut open = judged(&large);
        open.interfaces = Answer::None("no PR names one".to_owned());
        open.areas = Judged::open(&large, &id_of(&large)).areas;
        assert_eq!(open.areas.len(), map::AREAS);
        // As proposed, each area has something.
        let drawn = Map::of(&large, &id_of(&large), open.clone()).expect("a map");
        assert!(drawn.areas.iter().all(|it| !it.paths.is_empty()));
        Map::of(&large, &id_of(&large), open.clone()).expect("each path has an area");
        let one = open.areas[0].clone();
        open.areas.push(Drawn {
            name: Assignment::new("more").expect("a name"),
            ..one
        });
        assert!(Map::of(&large, &id_of(&large), open).is_err(), "seven");
    }

    /// Acceptance 8, the comparison: what grew with the landings and is not so now.
    #[test]
    fn what_grew_is_compared_with_what_is_there() {
        let now = gathered();
        let mut grown = Gathered::default();
        for change in &now.changes {
            grown.take(Gathered {
                sources: now
                    .sources
                    .iter()
                    .filter(|it| it.reference == change.child)
                    .cloned()
                    .collect(),
                children: now
                    .children
                    .iter()
                    .filter(|it| it.name == change.child)
                    .cloned()
                    .collect(),
                changes: vec![change.clone()],
                carried: Vec::new(),
                leaves: Vec::new(),
            });
        }
        assert_eq!(grown.changes, now.changes);
        assert_eq!(now.differences(&grown, &[]), Vec::<String>::new());
        // What the landing left is another thing now, and what an earlier cycle left
        // never grew.
        assert_ne!(now.carried, []);
        grown.carried.clone_from(&now.carried);
        assert_eq!(now.differences(&grown, &[]), Vec::<String>::new());
        grown.carried[0].what = Handed::Named("unread:q4".to_owned());
        assert_eq!(
            now.differences(&grown, &[]),
            [format!("changed {}: what is carried on", now.carried[0].id)]
        );
        grown.carried.clear();
        assert_eq!(now.differences(&grown, &[]), Vec::<String>::new());
        grown.changes.remove(0);
        grown.changes[0].text = Digest::of("before");
        let body = "## Acceptance\n- [ ] Another.\n".to_owned();
        grown.sources[2] = Source::new(Role::Child, "a/lib#4", "", "Title", body);
        assert_eq!(
            now.differences(&grown, &[]),
            [
                "changed a/app#11: it was left out",
                "changed a/app#12: its text",
                "changed a/lib#4: a/lib#4:acceptance:1",
            ]
        );
        let less = Gathered::default();
        assert_eq!(
            less.differences(&grown, &[snapshot()]),
            Vec::<String>::new()
        );
        assert_eq!(less.differences(&grown, &[]).len(), 2);
    }

    #[test]
    fn the_changes_of_a_target_take_their_landing_order() {
        let mut all = gathered();
        all.changes.swap(0, 1);
        let line: Vec<String> = [2, 6].map(|at| commit(at).as_str().to_owned()).into();
        all.order(APP, &line);
        assert_eq!(all.changes, gathered().changes);
    }

    /// A private harm makes the item that it is about private, and a new one too.
    #[test]
    fn a_private_harm_marks_its_item() {
        let named = |name: &str| ItemId::new(name).expect("an item");
        let harm = |name: &str, private| super::super::Harm {
            unshown: false,
            due: None,
            defect: named(name),
            severity: Severity::Blocking,
            private,
            findings: Vec::new(),
            why: "it is slow".to_owned(),
            prs: Vec::new(),
            older: false,
        };
        let mut carried = vec![unknown_rest("s1").expect("an item")];
        let harms = [
            harm("s1.no-remainder", true),
            harm("a", true),
            harm("b", false),
        ];
        found_wrong(&mut carried, &harms, 1).expect("marked");
        let ids: Vec<&str> = carried.iter().map(|it| it.id.as_str()).collect();
        assert_eq!(ids, ["kept-private.s1.no-remainder", "kept-private.a", "b"]);
        let again = kept_private(&carried[0].id).expect("an item");
        assert_eq!(again, carried[0].id);
        let private: Vec<bool> = carried.iter().map(|it| is_kept_private(&it.id)).collect();
        assert_eq!(private, [true, true, false]);
    }

    /// What a check left is one item, whichever name the cycle before gave it.
    #[test]
    fn a_harm_that_a_check_left_is_carried_once() {
        let named = |name: &str| ItemId::new(name).expect("an item");
        let open = |id: &str| Carried {
            prs: Vec::new(),
            id: named(id),
            step: None,
            what: Handed::Named("before".to_owned()),
            demands: None,
        };
        let harm = |private| super::super::Harm {
            prs: Vec::new(),
            unshown: false,
            due: None,
            defect: named("s3.no-remainder"),
            severity: Severity::Blocking,
            private,
            findings: Vec::new(),
            why: "it still fails".to_owned(),
            older: false,
        };
        for (had, private, wanted) in [
            (
                &["cycle-1.open.s3.no-remainder"][..],
                false,
                "s3.no-remainder",
            ),
            (
                &["s3.no-remainder", "cycle-1.open.s3.no-remainder"],
                false,
                "s3.no-remainder",
            ),
            (
                &["cycle-1.open.kept-private.s3.no-remainder"],
                false,
                "kept-private.s3.no-remainder",
            ),
            (&["s3.no-remainder"], true, "kept-private.s3.no-remainder"),
        ] {
            let mut carried: Vec<Carried> = had.iter().map(|it| open(it)).collect();
            carried.push(open("cycle-1.open.other"));
            found_wrong(&mut carried, &[harm(private)], 1).expect("marked");
            let ids: Vec<&str> = carried.iter().map(|it| it.id.as_str()).collect();
            assert_eq!(ids, [wanted, "cycle-1.open.other"], "{had:?}");
            assert_eq!(carried[0].what.facts(), ["it still fails"]);
        }
    }

    /// A judge learns what is there, and nothing of who judged it before.
    #[test]
    fn the_facts_name_no_judgment() {
        let item = || ItemId::new("7b-1").expect("an item");
        let said = |by: &str, side, why: &str| Said {
            by: Party::new(by).expect("a party"),
            exchange: 2,
            verdict: Verdict {
                claim: ClaimId::new("B001").expect("a claim"),
                side,
                grade: Grade::Severe,
                why: why.to_owned(),
                changed: None,
            },
        };
        let disagreement = Handed::Disagreement(left::Carried {
            item: item(),
            about: vec!["the write is lost".to_owned()],
            outcome: Settled::Left,
            said: vec![
                said("child-generic", Side::Repair, "src/a.rs:1 drops it"),
                said("child-peer", Side::Leave, "src/a.rs:3 writes it again"),
            ],
            decided_by: "a test".to_owned(),
        });
        let facts = disagreement.facts();
        assert_eq!(facts[0], "the write is lost");
        for (own, by) in [
            ("drops it", "child-generic"),
            ("writes it again", "child-peer"),
        ] {
            assert!(facts.iter().any(|it| it.contains(own)), "{facts:?}");
            assert!(!facts.iter().any(|it| it.contains(by)), "{facts:?}");
        }
        let of = |disagreement| Carried {
            prs: Vec::new(),
            id: item(),
            step: None,
            what: disagreement,
            demands: None,
        };
        assert!(!of(disagreement).is_about_words());
        // Nobody showed code for what the PR says of itself.
        let words = Handed::Disagreement(left::Carried {
            item: item(),
            about: vec!["the PR body is cut".to_owned()],
            outcome: Settled::Left,
            said: vec![said(
                "child-peer",
                Side::Leave,
                "epic/changes/a~app+1.md:3 has it",
            )],
            decided_by: "a test".to_owned(),
        });
        let facts = words.facts();
        let shown = "contract epic/changes/a~app+1.md:3: epic/changes/a~app+1.md:3 has it";
        assert_eq!(facts, ["the PR body is cut", shown]);
        assert!(of(words).is_about_words());
        let open = Handed::Open(Open {
            item: item(),
            severity: Severity::Blocking,
            why: "no test shows it".to_owned(),
            changed: Vec::new(),
        });
        assert_eq!(open.facts(), ["no test shows it"]);
        let gap = Handed::Gap(Gap {
            reviewer: Party::new("epic-generic").expect("a reviewer"),
            assignment: Assignment::new("whole").expect("a name"),
            what: Some(Obligation::Interface("run".to_owned())),
            why: "epic-generic was out".to_owned(),
        });
        assert_eq!(gap.facts(), ["the interface run was not examined"]);
    }

    fn by_a_test() -> Vec<Evidence> {
        vec![Evidence {
            kind: EvidenceKind::Test,
            reference: "a test".to_owned(),
            shows: "it passes".to_owned(),
        }]
    }

    fn repair(cause: Cause) -> LastRepair {
        let by = |test: &str| Evidence {
            reference: test.to_owned(),
            ..by_a_test().remove(0)
        };
        LastRepair {
            due: Due {
                cause,
                severity: Severity::Blocking,
                failure: "it fails".to_owned(),
                required: "it passes".to_owned(),
                cases: Vec::new(),
                proof: "a test".to_owned(),
                evidence: Vec::new(),
            },
            fix: Fix {
                commit: commit(2),
                change: "the call".to_owned(),
                failed: Shown::By(vec![by("the failure")]),
                cases: vec![vec![by("the example")]],
                nearby: Shown::By(vec![by("the neighbours")]),
                recovery: Shown::By(vec![by("the recovery")]),
                elsewhere: "nowhere".to_owned(),
                no_test: None,
                left: None,
            },
            reviewed: Vec::new(),
            changes: Vec::new(),
        }
    }

    /// However a place is written, its file is the same.
    #[test]
    fn two_places_in_one_file_are_told() {
        for (one, other, is_it) in [
            ("src/a.rs:1", "`src/a.rs`:30-32", true),
            ("src/a.rs:1, src/b.rs:2", "src/b.rs", true),
            ("**src/a_b.rs:24**", "src/a_b.rs:30", true),
            ("[src/a.rs:24](src/a.rs#L24)", "src/a.rs#L30", true),
            ("[src/a.rs](src/a.rs#L24)", "src/a.rs:30", true),
            ("[Makefile](Makefile#L3)", "Makefile:30", true),
            ("src/a.rs:1", "src/a.rss:1", false),
            (
                "app/[[...slug]]/page.tsx:24",
                "app/[[...slug]]/page.tsx:30",
                true,
            ),
            ("src/page (1).tsx:4", "src/page (1).tsx:9", true),
            ("the rule in Makefile", "the text in src/a.rs", false),
            ("Makefile", "a~app@main/Makefile:3", true),
            ("a~app@main/src/a.rs:1", "a~lib@main/src/a.rs:1", false),
            ("a~app@main/src/a.rs:1", "a~app@old/src/a.rs:7", true),
            ("[Makefile](Makefile)", "Makefile:3", true),
            ("[Makefile](a~app@main/Makefile)", "Makefile:3", true),
            ("Makefile (the check target)", "a~app@main/Makefile:3", true),
            ("Dockerfile lines 3-9", "Dockerfile:4", true),
            ("in the Jenkinsfile", "Jenkinsfile (the last stage)", true),
            ("Dockerfile lines 3, 9", "Dockerfile lines 4-6", true),
            ("src/a.rs(30,4)", "**src/a.rs:Lock**", true),
            ("docs/a.md#the-rule", "docs/a.md:30", true),
            ("a/app#12: the first", "a/app#14: the first", false),
            ("app/[id]/page.tsx:3", "app/[name]/page.tsx:3", false),
        ] {
            assert_eq!(is_in_one_file(one, other), is_it, "{one} {other}");
        }
    }

    /// What is about the words of a PR, and what lies on such an item.
    #[test]
    fn a_repair_is_about_words_where_nothing_else_was_shown() {
        let evidence = by_a_test();
        // What the author says of a repair doesn't make it one of the PR's words.
        let mut code = repair(Cause::Job("CI".to_owned()));
        code.fix.change = "the call, and the PR description too".to_owned();
        let of = |it: LastRepair| Carried {
            id: ItemId::new("s1.q3").expect("an item"),
            step: None,
            prs: Vec::new(),
            what: Handed::Repair(Box::new(it)),
            demands: None,
        };
        assert!(!of(code.clone()).is_about_words());
        code.due.failure = "the PR description is wrong".to_owned();
        // Its repair was shown by a test.
        assert!(!of(code.clone()).is_about_words());
        let none = || Shown::Not {
            why: "it is text".to_owned(),
        };
        (code.fix.failed, code.fix.nearby, code.fix.recovery) = (none(), none(), none());
        code.fix.cases.clear();
        assert!(of(code.clone()).is_about_words());
        code.due.evidence.clone_from(&evidence);
        assert!(!of(code.clone()).is_about_words());
        // What lies in a file that it names or that its repair changed is on it.
        let mut changed = code.clone();
        changed.due.failure = "src/a.rs cuts it, as Justfile and lib/[id].rs do".to_owned();
        changed.changes = vec![left::Touched {
            change: left::Change {
                pr: format!("{APP}#12"),
                from: commit(1),
                to: commit(2),
                digest: Digest::of("it"),
            },
            paths: vec![
                "src/b.rs".to_owned(),
                "src/[id]/page (1).tsx".to_owned(),
                "Makefile".to_owned(),
            ],
            equivalent: false,
        }];
        let changed = of(changed);
        for (at, said, is_it) in [
            ("src/a.rs:4", "", true),
            ("a~app@main/src/b.rs:4", "", true),
            ("src/c.rs:4", "", false),
            ("src/c.rs:4", "as s1.q3 tells", true),
            ("Makefile:8", "", true),
            ("src/[id]/page (1).tsx:4", "", true),
            ("lib/[id].rs:4", "", true),
            ("Makefile", "", true),
            ("the rule in Makefile", "", true),
            ("a~app@main/Makefile", "", true),
            ("src/c.rs:4; Justfile", "", true),
            ("Dockerfile:8", "", false),
            ("Dockerfile", "", false),
            ("it", "", true),
            ("cuts of it", "", false),
            ("**src/a.rs:30**", "", true),
            ("src/a.rs#L30", "", true),
            ("[the rule](src/a.rs#L30)", "", true),
            ("**src/c.rs:30**", "", false),
        ] {
            assert_eq!(is_on(&changed, at, &[said]), is_it, "{at} {said}");
        }
        // A check that finds it unmet hands on what was shown too.
        let verdict = Checked {
            cause: Cause::Item(ItemId::new("left-1").expect("an item")),
            done: false,
            why: "it is still wrong".to_owned(),
            cases: Vec::new(),
        };
        // Of a private one the files too, whatever their names, also where the check is the
        // first to tell that it is private.
        let mut private = changed.clone();
        private.id = kept_private(&private.id).expect("an item");
        let telling = Checked {
            why: "an attacker steals the credential".to_owned(),
            ..verdict.clone()
        };
        for (one, verdict, is_it) in [
            (private, &verdict, true),
            (changed.clone(), &telling, true),
            (changed, &verdict, false),
        ] {
            let mut carried = vec![one];
            let harms = left_harms(&carried, std::slice::from_ref(verdict)).expect("harms");
            found_wrong(&mut carried, &harms, 1).expect("marked");
            assert_eq!(is_kept_private(&carried[0].id), is_it);
            for at in ["src/b.rs:4", "src/[id]/page (1).tsx:4", "Makefile:8"] {
                assert_eq!(is_on(&carried[0], at, &[]), is_it, "{at}");
            }
            assert!(!is_on(&carried[0], "src/c.rs:4", &[]));
        }
        let mut carried = vec![of(code)];
        let harms = left_harms(&carried, &[verdict]).expect("harms");
        found_wrong(&mut carried, &harms, 1).expect("marked");
        assert!(matches!(carried[0].what, Handed::Open(_)));
        assert!(!carried[0].is_about_words());
    }

    /// Whoever decides on a harm later has the condition that was settled, with each case.
    #[test]
    fn a_harm_keeps_the_condition_that_was_settled() {
        let mut code = repair(Cause::Job("CI".to_owned()));
        code.due.cases = vec!["an empty page".to_owned(), "a stop".to_owned()];
        let due = code.due.clone();
        let mut carried = vec![Carried {
            id: ItemId::new("s1.q3").expect("an item"),
            step: None,
            prs: Vec::new(),
            what: Handed::Repair(Box::new(code)),
            demands: None,
        }];
        let verdict = Checked {
            cause: Cause::Item(ItemId::new("left-1").expect("an item")),
            done: false,
            why: "it is still wrong".to_owned(),
            cases: Vec::new(),
        };
        let harms = left_harms(&carried, std::slice::from_ref(&verdict)).expect("harms");
        // The resolution gets the condition of the repair as it was settled.
        let projects = ["a/app".to_owned()];
        let audience = Audience {
            projects: &projects,
            closed: &[],
        };
        let keeps = |harms: &[super::super::Harm]| {
            let open = found_late(&harms[0], &[], audience);
            let told = &open[0].finding.told.as_ref().expect("its text").due;
            assert!(told.failure.contains("it is still wrong"), "{told:?}");
            assert!(told.failure.contains(&due.failure), "{told:?}");
            assert_eq!(told.required, due.required);
            assert_eq!((&told.cases, &told.proof), (&due.cases, &due.proof));
        };
        keeps(&harms);
        // So it gets that of an item which ended without an agreement and is to be repaired.
        let apart = Carried {
            what: Handed::Disagreement(left::Carried {
                item: carried[0].id.clone(),
                about: vec!["a page is lost".to_owned()],
                outcome: Settled::Repair {
                    severity: due.severity,
                    condition: Condition {
                        failure: due.failure.clone(),
                        required: due.required.clone(),
                        cases: due.cases.clone(),
                        proof: due.proof.clone(),
                        ways: Vec::new(),
                    },
                },
                said: Vec::new(),
                decided_by: "a test".to_owned(),
            }),
            ..carried[0].clone()
        };
        keeps(&left_harms(&[apart], std::slice::from_ref(&verdict)).expect("harms"));
        found_wrong(&mut carried, &harms, 1).expect("marked");
        // The next search reads each case too.
        let facts = carried[0].what.facts().join("\n");
        assert!(
            facts.contains("Case: an empty page\nCase: a stop\nProof: a test"),
            "{facts}"
        );
    }

    /// A check of this alone has the commits too, and the test that its author names.
    fn a_check_is_told(what: Handed, facts: &[String], commits: &str) {
        let one = Carried {
            id: ItemId::new("s1.last-repair.7b-1").expect("an id"),
            step: Some("s1".to_owned()),
            prs: Vec::new(),
            what,
            demands: None,
        };
        let (_, told) = left_due(&one, 1).expect("a condition");
        assert!(told.contains(commits), "{told}");
        for shown in &facts[facts.len() - 4..] {
            assert!(told.contains(shown), "{shown}: {told}");
        }
    }

    #[test]
    fn what_a_review_left_is_carried_by_name() {
        let repaired = Settled::Repair {
            severity: Severity::Critical,
            condition: Condition {
                failure: "it fails".to_owned(),
                required: "it passes".to_owned(),
                cases: Vec::new(),
                proof: "a test".to_owned(),
                ways: Vec::new(),
            },
        };
        let left = Left {
            place: Place {
                unit: Unit::Child {
                    step: "s1".to_owned(),
                },
                ..place(EPIC, 1)
            },
            revisions: Vec::new(),
            repairs: vec![
                repair(Cause::Job("CI/a b".to_owned())),
                repair(Cause::Job("CI/a/b".to_owned())),
            ],
            disagreements: [("7b-1", repaired), ("7b-2", Settled::Left)]
                .map(|(name, outcome)| left::Carried {
                    item: ItemId::new(name).expect("an item"),
                    about: Vec::new(),
                    outcome,
                    said: Vec::new(),
                    decided_by: "a test".to_owned(),
                })
                .into(),
            open: Vec::new(),
            gaps: vec![Gap {
                reviewer: Party::new("epic-generic").expect("a reviewer"),
                assignment: Assignment::new("whole").expect("a name"),
                what: None,
                why: "it was out".to_owned(),
            }],
        };
        // The repair's own evidence is a fact too.
        let mut first = left.repairs[0].clone();
        let revision = |head| Revision {
            of: "a/app!7".to_owned(),
            base: commit(1),
            head: commit(head),
        };
        first.reviewed = vec![revision(3)];
        first.changes = vec![left::Touched {
            change: left::Change {
                pr: "a/app!7".to_owned(),
                from: commit(3),
                to: commit(2),
                digest: Digest::of("it"),
            },
            paths: Vec::new(),
            equivalent: false,
        }];
        let handed = Handed::Repair(Box::new(first));
        let facts = handed.facts();
        // Whoever looks first at what nobody checked has both commits.
        let both = format!(
            "a/app!7: read last at {}, repaired at {}",
            commit(3),
            commit(2)
        );
        assert_eq!(facts[0], both);
        a_check_is_told(handed, &facts, &both);
        assert!(facts.contains(&"test the example: it passes".to_owned()));
        let ids = |left: &Left| -> Vec<String> {
            let items = carried_from(left).expect("items");
            items.iter().map(|it| it.id.to_string()).collect()
        };
        assert_eq!(
            ids(&left),
            [
                "s1.repair.job-CI-a-b",
                "s1.repair.job-CI-a-b.2",
                "s1.disagreement.7b-1",
                "s1.leave.7b-2",
                "s1.gap.epic-generic.whole",
            ]
        );
        let cycle = Left {
            place: place(EPIC, 1),
            ..left
        };
        // What a cycle left is among the claims of its rounds.
        assert_eq!(
            ids(&cycle)[2..],
            [
                "cycle-1.disagreement.7b-1",
                "cycle-1.gap.epic-generic.whole"
            ]
        );
    }

    /// Code can handle such words too (I-Gate-1).
    #[test]
    fn an_item_with_code_or_a_test_is_not_about_words() {
        let piece = |kind, reference: &str| Evidence {
            kind,
            reference: reference.to_owned(),
            shows: "it is cut".to_owned(),
        };
        let code = piece(EvidenceKind::Code, "a~app@src/a.rs:3");
        let test = piece(EvidenceKind::Test, "a~app@tests/a.rs:3");
        let no_test = piece(EvidenceKind::Test, "none");
        let by_name = piece(EvidenceKind::Test, "none::round_trip");
        let told = piece(EvidenceKind::Contract, "epic/changes/a~app+3.md:1");
        for failure in [
            "the renderer truncates the PR body",
            "the merge request's title loses its number",
            "the generated commit message is empty",
        ] {
            for (evidence, is_it) in [
                (&code, false),
                (&test, false),
                (&by_name, false),
                (&no_test, true),
                (&told, true),
            ] {
                let Evidence {
                    kind,
                    reference,
                    shows,
                } = evidence;
                let why = format!(
                    "{failure}\n{} {reference}: {shows}\nRequired: all of it",
                    kind.word()
                );
                let item = Carried {
                    prs: Vec::new(),
                    id: ItemId::new("s1.q3").expect("an item"),
                    step: None,
                    what: Handed::Open(Open {
                        item: ItemId::new("s1.q3").expect("an item"),
                        severity: Severity::Blocking,
                        why,
                        changed: Vec::new(),
                    }),
                    demands: None,
                };
                assert_eq!(item.is_about_words(), is_it, "{failure}, {reference}");
            }
        }
    }

    #[test]
    fn only_an_item_about_a_prs_words_is_about_words() {
        for (fact, is_it) in [
            ("The description of the pull request hides it", true),
            ("The merge request's title says another thing", true),
            ("The PR description names the finding", true),
            ("The commit message names no issue", true),
            ("The description of a product is cut off", false),
            ("The pull request loses an order", false),
            ("The prose of the title is wrong", false),
            ("The PR body omits the issue", true),
            ("The title of pull request a/app#14 is cut off", true),
            ("A PR loses an order. Its title says so", false),
        ] {
            let item = Carried {
                id: ItemId::new("s1.q3").expect("an item"),
                step: None,
                prs: Vec::new(),
                what: Handed::Named(fact.to_owned()),
                demands: None,
            };
            assert_eq!(item.is_about_words(), is_it, "{fact}");
        }
    }
}
