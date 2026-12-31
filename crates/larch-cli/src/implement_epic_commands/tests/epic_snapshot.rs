//! The frozen snapshot of an epic and its map (#9562), on both fake forges and
//! real repositories.
#[cfg(test)]
pub(super) mod epic_snapshot_tests {
    use super::super::{landed::landed_tests::Epic, names};
    use crate::implement_epic_commands::{
        epic_snapshot::{self, folder},
        programs::set_test_programs,
    };
    use larch_core::{
        implement_epic::{
            epic_snapshot::{
                Role, Snapshot,
                map::{Answer, Interface, Judged, Kind, Map},
                place, renamed, tree_name,
            },
            forge::{Branch, ForgeKind},
            going_on::{Harm, Repaired, Verified, check_place},
            grand_review::New,
            table::{Step, StepKind},
        },
        review_engine::{
            evidence::unit_name,
            ledger::{Covered, Excluded, Kind as Why, Status},
            left::{Left, Open},
            record,
            subject::{Digest, ItemId, Revision, Severity},
        },
    };
    use larch_test_support::{RecordedGit, git};
    use std::{
        fs,
        path::{Path, PathBuf},
        sync::Arc,
    };

    const BODY: &str = "What it is.\n\n## Exit\n\n1. All of it.\n2. Fast.\n";

    /// An epic with three children, the last of them in another project.
    pub(in super::super) struct Review {
        pub(in super::super) epic: Epic,
        steps: Vec<Step>,
    }

    impl Review {
        fn new(kind: ForgeKind) -> Self {
            let epic = Epic::new(kind);
            set_test_programs(Arc::new(RecordedGit::new("epic_snapshot")));
            let steps = Vec::new();
            let review = Self { epic, steps };
            let (app, lib) = review.projects();
            // GitHub numbers a PR as an issue; on GitLab they are apart.
            let prose = match kind {
                ForgeKind::GitHub => "Only prose, after #9 and #11.\n",
                ForgeKind::GitLab => "Only prose, after #9 and !11, for &7.\n",
            };
            for (issue, body) in [
                (format!("{app}#2"), "## Acceptance\n\n1. One.\n2. Two.\n"),
                (format!("{app}#3"), prose),
                (format!("{lib}#4"), "## Acceptance\n\n- Lib.\n"),
                (format!("{app}#9"), "Something else.\n"),
            ] {
                review
                    .epic
                    .looped
                    .world
                    .forge
                    .add_issue(&issue, "Child", body);
                if !issue.ends_with("#9") {
                    review.issue(&issue, |it| it.parent = Some(review.epic.run.epic()));
                }
            }
            if kind == ForgeKind::GitLab {
                let other = format!("{}&7", app.split_once('/').expect("a group").0);
                review
                    .epic
                    .looped
                    .world
                    .forge
                    .add_issue(&other, "Another", "Its aim.\n");
                // An epic within the epic is a child too.
                let nested = other.replace("&7", "&8");
                let forge = &review.epic.looped.world.forge;
                forge.add_issue(&nested, "Nested", "## Acceptance\n\n- Nested.\n");
                review.issue(&nested, |it| it.parent = Some(review.epic.run.epic()));
            }
            review.issue(&review.epic.run.epic(), |it| BODY.clone_into(&mut it.body));
            review
        }

        pub(in super::super) fn projects(&self) -> (&'static str, &'static str) {
            (self.epic.app(), names(self.epic.kind).lib)
        }

        fn issue(&self, name: &str, change: impl FnOnce(&mut larch_test_support::FakeIssue)) {
            let mut state = self.epic.looped.world.forge.state();
            change(state.issues.get_mut(name).expect("an issue"));
        }

        /// PR `number` of `project` lands `files` for `issue`, and is recorded.
        pub(in super::super) fn land(
            &mut self,
            project: &str,
            issue: u32,
            number: u32,
            files: &[(&str, &str)],
        ) {
            let commit = self.epic.squashed(project, number, files);
            assert_eq!(commit.len(), 40);
            let name = format!("s{issue}-{number}");
            let mut step = self
                .epic
                .step_in(project, &name, StepKind::Issue, &[number]);
            step.issue = Some(format!("{project}#{issue}"));
            self.steps.push(step);
            self.epic.save(self.steps.clone());
            self.epic.record();
        }

        /// All three children landed.
        pub(in super::super) fn landed(kind: ForgeKind) -> Self {
            let mut review = Self::new(kind);
            let (app, lib) = review.projects();
            review.land(app, 2, 11, &[("src/one.txt", "e1\n")]);
            review.land(app, 3, 12, &[("a.txt", "a\nb\nc\ne2\n")]);
            review.land(lib, 4, 11, &[("lib.txt", "l1\n")]);
            review
        }

        fn dir(&self, cycle: u8) -> PathBuf {
            let lines = self.freeze(cycle, "");
            PathBuf::from(value(&lines, "folder "))
        }

        fn freeze(&self, cycle: u8, more: &str) -> Vec<String> {
            let words = format!("epic-snapshot --cycle {cycle}{more}");
            self.epic.verb(&words).expect("a snapshot")
        }

        pub(in super::super) fn snapshot(&self, cycle: u8) -> Snapshot {
            let path = self.dir(cycle).join("snapshot.json");
            let text = fs::read_to_string(path).expect("snapshot");
            let at = place(&self.epic.run.epic(), cycle);
            let read = record::read("it", Some(&text), &at).expect("a record");
            read.expect("a snapshot")
        }

        /// The check of the first cycle's repair found out what is `wrong` in what its
        /// review left.
        fn found_wrong(&self, revisions: Vec<Revision>, wrong: &str) {
            let run = &self.epic.run;
            let checked = Verified {
                place: check_place(&run.epic(), 1),
                revisions,
                repairs: vec![Repaired {
                    step: "s3-15".to_owned(),
                    prs: vec![self.epic.pr(self.projects().0, 15)],
                    boundaries: Vec::new(),
                }],
                conditions: Vec::new(),
                new: New::default(),
                left: vec![Harm {
                    defect: ItemId::new("s3-15.no-remainder").expect("an item"),
                    severity: Severity::Critical,
                    private: false,
                    findings: Vec::new(),
                    why: wrong.to_owned(),
                    older: false,
                }],
            };
            let dir = folder(run).join(unit_name(&checked.place.unit));
            fs::create_dir_all(&dir).expect("folder");
            let text = record::write(&checked).expect("a record");
            fs::write(dir.join("outcome.json"), text).expect("checked");
        }

        /// Every question of the cycle answered with none, but for `interfaces`.
        fn judge(&self, cycle: u8, interfaces: Answer<Interface>) -> Map {
            let dir = self.dir(cycle);
            let text = fs::read_to_string(dir.join("to-judge.json")).expect("questions");
            let mut judged: Judged = serde_json::from_str(&text).expect("questions");
            let ledger = &mut judged.ledger;
            for entry in &mut ledger.obligations {
                entry.status = Status::NotApplicable;
                entry.read_at = none();
                "it is settled elsewhere".clone_into(&mut entry.reason);
            }
            let mut titles = ledger.obligations[0].clone();
            "titles".clone_into(&mut titles.id);
            ledger.obligations.push(titles);
            // What the questions leave open is in the list of items.
            let known: Vec<String> = ledger.coverage.iter().map(|it| it.items.clone()).collect();
            let items = fs::read_to_string(dir.join("items.tsv")).expect("items");
            for item in items.lines().filter_map(|it| it.split('\t').next()) {
                let is_title = item.ends_with(":title");
                let excluded = Excluded {
                    kind: Why::Context,
                    reason: "it explains".to_owned(),
                };
                if !known.iter().any(|it| it == item) {
                    ledger.coverage.push(Covered {
                        items: item.to_owned(),
                        obligations: is_title.then(|| "titles".to_owned()).into_iter().collect(),
                        excluded: (!is_title).then_some(excluded),
                    });
                }
            }
            for item in &self.snapshot(cycle).gathered.carried {
                judged.about.insert(item.id.to_string(), none());
            }
            if judged.interfaces == Answer::Open {
                judged.interfaces = interfaces;
            }
            let file = dir.join("judged.json");
            let text = serde_json::to_string(&judged).expect("judged");
            fs::write(&file, text).expect("judged");
            let words = format!("epic-map --cycle {cycle} --judged {}", file.display());
            let lines = self.epic.verb(&words).expect("a map");
            let count = judged.ledger.obligations.len();
            assert_eq!(
                value(&lines, "obligations "),
                format!("{count} satisfied=0 gap=0 untested=0 not-applicable={count} blocked=0")
            );
            assert!(lines.last().expect("a line").ends_with(" complete"));
            let text = fs::read_to_string(dir.join("map.json")).expect("map");
            let at = place(&self.epic.run.epic(), cycle);
            record::read("it", Some(&text), &at)
                .expect("a map")
                .expect("a map")
        }

        fn url(&self, project: &str, url: String) {
            let mut state = self.epic.looped.world.forge.state();
            state.settings.get_mut(project).expect("project").clone_url = url;
        }

        /// Cycle 1, and what it `left`, as they were written before the epic's
        /// repository moved to its name of now. They keep their ids.
        fn made_before_a_move(&self, left: &Path) {
            let app = self.epic.app();
            let old = "x/old";
            let back = [(app.to_owned(), old.to_owned())];
            let run = &self.epic.run;
            let folder = epic_snapshot::folder(run);
            let dir = folder.join("cycle-1");
            let at = place(&run.epic(), 1);
            let snapshot = renamed(&self.snapshot(1), &back).expect("the old names");
            let text = record::write(&snapshot).expect("a snapshot");
            let id = Digest::of(&text);
            fs::write(dir.join("snapshot.json"), &text).expect("snapshot");
            fs::write(dir.join("snapshot.id"), format!("{id}\n")).expect("id");
            let map = fs::read_to_string(dir.join("map.json")).expect("map");
            let map: Map = record::read("it", Some(&map), &at)
                .expect("a map")
                .expect("one");
            let mut map = renamed(&map, &back).expect("the old names");
            map.snapshot = id.clone();
            map.ledger.snapshot_sha256 = id.to_string();
            fs::write(dir.join("map.json"), record::write(&map).expect("a map")).expect("map");
            let grown = folder.join("grown.json");
            for file in [&grown, left] {
                let text = fs::read_to_string(file).expect("a record");
                fs::write(
                    file,
                    text.replace(&format!("{app}#1\""), &format!("{old}#1\"")),
                )
                .expect("a record");
            }
            let line = format!("/loops/old\t{old}\t{app}\t7\tdone\n");
            let shared = folder.parent().expect("the loop");
            fs::write(shared.join("relocations.tsv"), line).expect("a move");
            fs::remove_file(dir.join("said.txt")).expect("said");
            let lines = self.freeze(1, "");
            assert_eq!(
                value(&lines, "what the freeze said "),
                "is lost: no said.txt"
            );
            assert_eq!(value(&lines, "snapshot "), format!("{id} complete"));
            assert!(dir.join("trees").join(tree_name(old, "main")).is_dir());
        }

        fn break_off(&self, project: &str) {
            self.url(project, "/nonexistent/lib".to_owned());
        }

        fn mend(&self, project: &str) {
            self.url(project, self.epic.repo(project).display().to_string());
        }
    }

    fn none<T>() -> Answer<T> {
        Answer::None("nobody found one".to_owned())
    }

    fn value<'a>(lines: &'a [String], start: &str) -> &'a str {
        let mut found = lines.iter().filter_map(|line| line.strip_prefix(start));
        found
            .next()
            .unwrap_or_else(|| panic!("no {start}: {lines:?}"))
    }

    /// Acceptance 1, 2, 7 and 8: every child's work once, at commits that stay
    /// when the branches move on and the trees are deleted.
    fn a_snapshot_stays_as_it_was(kind: ForgeKind) {
        let review = Review::landed(kind);
        let (app, lib) = review.projects();
        let epic = &review.epic;
        let (at_app, at_lib) = (epic.shown(app), epic.shown(lib));
        let lines = review.freeze(1, "");
        assert!(
            !lines.iter().any(|it| it.starts_with("changed ")),
            "{lines:?}"
        );
        let id = value(&lines, "snapshot ").to_owned();
        assert!(id.ends_with(" complete"), "{lines:?}");

        let snapshot = review.snapshot(1);
        let changes = &snapshot.gathered.changes;
        let prs: Vec<&str> = changes.iter().map(|it| it.pr.as_str()).collect();
        assert_eq!(prs, [epic.pr(app, 11), epic.pr(app, 12), epic.pr(lib, 11)]);
        let paths: Vec<String> = snapshot.paths().keys().map(ToString::to_string).collect();
        let trees = [app, lib].map(|it| tree_name(it, "main"));
        let expected = [
            format!("{}/a.txt", trees[0]),
            format!("{}/src/one.txt", trees[0]),
            format!("{}/lib.txt", trees[1]),
        ];
        assert_eq!(paths, expected);
        let nested = usize::from(kind == ForgeKind::GitLab);
        assert_eq!(snapshot.criteria.len(), 6 + nested);
        assert_eq!(snapshot.gathered.children.len(), 3 + nested);
        let referred = snapshot.gathered.sources.iter();
        let referred = referred.filter(|it| it.role == Role::Reference);
        assert_eq!(referred.count(), 1);
        let control = snapshot.gathered.sources.iter();
        let control = control.filter(|it| it.role == Role::Control).count();
        assert_eq!(control, usize::from(kind == ForgeKind::GitLab));
        // Questions that nobody answered are refused by the first open line.
        let words = "epic-map --cycle 1 --judged";
        let file = review.dir(1).join("to-judge.json");
        let words = format!("{words} {}", file.display());
        let why = epic.verb(&words).expect_err("open questions");
        let fault = "ledger-violation constraint=revision entry=";
        assert!(why.contains(fault), "{why}");
        // Whatever a judgment holds, its refusal is one short line.
        let text = fs::read_to_string(review.dir(1).join("to-judge.json")).expect("questions");
        let twice = format!("\\u001b[2J{}", "x".repeat(9_000));
        let twice = format!(
            "{{\"{twice}\":1,\"{twice}\":1,{}",
            &text[text.find('{').expect("an object") + 1..]
        );
        let file = review.dir(1).join("twice.json");
        fs::write(&file, twice).expect("a judgment");
        let why = epic
            .verb(&format!("epic-map --cycle 1 --judged {}", file.display()))
            .expect_err("a key is there twice");
        assert!(why.len() < 1_500 && !why.contains('\u{1b}'), "{why}");
        let map = review.judge(1, none());
        assert_eq!(map.areas.len(), 1);
        assert_eq!(map.areas[0].obligations.len(), map.ledger.obligations.len());

        // The branches move on, and the clones are gone.
        epic.on_main(app, "other", &[("a.txt", "z\n")]);
        let dir = review.dir(1);
        fs::remove_dir_all(dir.join("trees")).expect("trees");
        fs::remove_dir_all(dir.join("changes")).expect("patches");
        let questions = dir.join("to-judge.json");
        let asked = fs::read_to_string(&questions).expect("questions");
        fs::remove_file(&questions).expect("questions");
        let lines = review.freeze(1, "");
        assert_eq!(value(&lines, "snapshot "), id);
        assert_eq!(review.snapshot(1), snapshot);
        assert_eq!(fs::read_to_string(&questions).expect("again"), asked);
        for (tree, head) in trees.iter().zip([&at_app, &at_lib]) {
            let there = git(&dir.join("trees").join(tree), &["rev-parse", "HEAD"]);
            assert_eq!(there, *head);
        }
        let file = format!("{}-12.patch", app.replace('/', "~"));
        let patch = fs::read_to_string(dir.join("changes").join(file)).expect("a patch");
        assert!(patch.contains("\n+e2"), "{patch}");

        // What can't be made again is named, and the id is the same.
        fs::remove_dir_all(dir.join("trees").join(&trees[1])).expect("tree");
        review.break_off(lib);
        let lines = review.freeze(1, "");
        assert!(value(&lines, "missing ").starts_with(&format!("{lib} main: ")));
        assert_eq!(
            value(&lines, "snapshot "),
            id.replace(" complete", " incomplete")
        );

        // A record that was changed is refused.
        let record = dir.join("snapshot.json");
        let text = fs::read_to_string(&record).expect("snapshot");
        fs::write(&record, text.replace("Only prose", "No prose")).expect("snapshot");
        let why = epic.verb("epic-snapshot --cycle 1").expect_err("changed");
        assert!(why.contains("is not the snapshot"), "{why}");
    }

    #[test]
    fn a_snapshot_stays_as_it_was_on_github() {
        a_snapshot_stays_as_it_was(ForgeKind::GitHub);
    }

    #[test]
    fn a_snapshot_stays_as_it_was_on_gitlab() {
        a_snapshot_stays_as_it_was(ForgeKind::GitLab);
    }

    /// Acceptance 4 and 7: a project that can't be read is named, and what was
    /// read of the others is fixed. Two branches of one project are two trees.
    #[test]
    fn an_unreadable_project_is_incomplete_by_name() {
        let mut review = Review::landed(ForgeKind::GitLab);
        let (app, lib) = review.projects();
        let head = review.epic.shown(app);
        // A landing on another branch of the same project.
        review.epic.git(app, &["branch", "release", "main~1"]);
        let at = review.epic.git(app, &["rev-parse", "release"]);
        let files: &[(&str, &str)] = &[("r.txt", "e3\n")];
        review.epic.open(app, 13, "release", &[files]);
        review.epic.git(app, &["checkout", "-q", "release"]);
        let commit = review.epic.commit(app, "squash 13", files);
        review.epic.git(app, &["checkout", "-q", "main"]);
        let release = Branch {
            head: commit.clone(),
            protected: false,
            default: false,
        };
        let mut state = review.epic.looped.world.forge.state();
        state.branches.insert(format!("{app}:release"), release);
        drop(state);
        review.epic.merged(app, 13, &commit);
        review
            .steps
            .push(review.epic.step("s13", StepKind::Issue, &[13]));
        review.epic.save(review.steps.clone());
        review.epic.record();

        review.break_off(lib);
        let lines = review.freeze(1, "");
        assert!(
            lines
                .iter()
                .any(|it| it.starts_with(&format!("missing {lib} main: ")))
        );
        assert!(lines.last().expect("a line").ends_with(" incomplete"));
        let first = review.snapshot(1);
        assert!(!first.is_complete());

        // It can be read again, and somebody's edit and another PR landed meanwhile.
        review.mend(lib);
        review.epic.on_main(app, "other", &[("src/one.txt", "z\n")]);
        review.land(app, 2, 14, &[("late.txt", "e4\n")]);
        let lines = review.freeze(1, "");
        let late = format!(
            "later {}: it landed after the freeze",
            review.epic.pr(app, 14)
        );
        assert!(lines.contains(&late), "{lines:?}");
        assert!(
            lines.last().expect("a line").ends_with(" complete"),
            "{lines:?}"
        );
        let whole = review.snapshot(1);
        assert_eq!(whole.revisions, first.revisions);
        assert_eq!(whole.later, []);
        let main = whole.revision(app, "main").expect("main");
        let release = whole.revision(app, "release").expect("release");
        assert_eq!(
            (main.head.as_str(), release.head.as_str()),
            (&*head, &*commit)
        );
        assert_eq!(release.start.as_str(), at);
        assert_eq!(whole.gathered.changes.len(), 4);
    }

    /// Acceptance 8: what landed unseen, a PR's text and a criterion that changed
    /// after they were recorded are each found.
    #[test]
    fn the_freeze_finds_what_the_landings_did_not_bring() {
        let mut review = Review::new(ForgeKind::GitHub);
        let (app, lib) = review.projects();
        review.land(app, 2, 11, &[("one.txt", "e1\n")]);
        let grown = epic_snapshot::folder(&review.epic.run).join("grown.json");
        fs::remove_file(grown).expect("lost");
        review.land(app, 3, 12, &[("two.txt", "e2\n")]);
        review.land(lib, 4, 11, &[("lib.txt", "l1\n")]);
        let (one, two) = (review.epic.pr(app, 11), review.epic.pr(app, 12));
        let mut state = review.epic.looped.world.forge.state();
        state.changes.get_mut(&two).expect("12").description = "Other words.".to_owned();
        drop(state);
        let issue = format!("{lib}#4");
        review.issue(&issue, |it| it.body = it.body.replace("Lib.", "Another."));
        review.issue(&format!("{app}#9"), |it| {
            it.title = "[EPIC] More".to_owned();
        });
        review.issue(&format!("{app}#3"), |it| {
            it.body = "After #9 and #77.\n".to_owned();
        });
        let lines = review.freeze(1, "");
        for line in [
            format!("changed {one}: it was left out"),
            format!("changed {two}: its text"),
            format!("changed {issue}: {issue}:acceptance:1"),
        ] {
            assert!(lines.contains(&line), "{line}: {lines:?}");
        }
        // An issue that nobody can read, until somebody says that it is none.
        assert!(value(&lines, "missing ").starts_with(&format!("{app}#77: ")));
        let words = ["epic-snapshot", "--cycle", "1", "--without"];
        let words = format!("{} {app}#77 gone", words.join(" "));
        let lines = review.epic.verb(&words).expect("a snapshot");
        assert_eq!(value(&lines, "left-out "), format!("{app}#77: gone"));
        assert!(
            lines.last().expect("a line").ends_with(" complete"),
            "{lines:?}"
        );
        let sources = review.snapshot(1).gathered.sources;
        assert_eq!(
            sources.iter().filter(|it| it.role == Role::Control).count(),
            1
        );
    }

    /// The map that a cycle's reviewers read stays that cycle's map (#9563).
    #[test]
    fn a_map_that_was_read_is_not_replaced() {
        let review = Review::landed(ForgeKind::GitHub);
        review.snapshot(1);
        review.judge(1, none());
        let of = |name: &str| review.dir(1).join(name);
        let map = fs::read_to_string(of("map.json")).expect("map");
        let read = map.replace("it is settled elsewhere", "it is settled there");
        assert_ne!(read, map);
        fs::write(of("map-read.json"), &read).expect("the copy");
        let again = format!(
            "epic-map --cycle 1 --judged {}",
            of("judged.json").display()
        );
        for words in [again.as_str(), "epic-snapshot --cycle 2"] {
            let why = review.epic.verb(words).expect_err("another map");
            assert!(why.contains("is not the map that"), "{words}: {why}");
        }
        assert_eq!(fs::read_to_string(of("map.json")).expect("map"), map);
        fs::write(of("map-read.json"), "{}").expect("the copy");
        assert!(review.epic.verb(&again).is_err(), "a damaged copy");
        // A round began, and nothing says what its reviewers read.
        fs::remove_file(of("map-read.json")).expect("removed");
        fs::create_dir(of("round-1")).expect("a round");
        for words in [again.as_str(), "epic-snapshot --cycle 2"] {
            let why = review.epic.verb(words).expect_err("no copy");
            assert!(why.contains("map-read.json is gone"), "{words}: {why}");
        }
    }

    /// Acceptance 3: the second cycle reads the repairs, what they touch, and
    /// every criterion of the epic's end.
    #[test]
    fn a_second_cycle_reads_what_is_new() {
        let mut review = Review::landed(ForgeKind::GitHub);
        let (app, lib) = review.projects();
        let why = review
            .epic
            .verb("epic-snapshot --cycle 2")
            .expect_err("no first");
        assert!(why.contains("cycle 1 has no complete snapshot"), "{why}");
        let interface = |name: &str, path: String| Interface {
            name: name.to_owned(),
            kind: Kind::FileFormat,
            producers: Answer::Found(vec![path.try_into().expect("a path")]),
            consumers: none(),
            said: Vec::new(),
        };
        let tree = |project: &str, path: &str| format!("{}/{path}", tree_name(project, "main"));
        let both = vec![
            interface("letters", tree(app, "a.txt")),
            interface("words", tree(lib, "lib.txt")),
        ];
        let first = review.snapshot(1);
        review.judge(1, Answer::Found(both));

        review.land(app, 3, 15, &[("a.txt", "a\nb\nc\ne5\n")]);
        let why = review
            .epic
            .verb("epic-snapshot --cycle 2")
            .expect_err("no rest");
        assert!(why.contains("give what cycle 1 left"), "{why}");
        // What nobody could examine is not lost with an unchanged child.
        let judged = review.dir(1).join("judged.json");
        let whole = fs::read_to_string(&judged).expect("judged");
        let blocked = whole.replacen("\"not_applicable\"", "\"blocked\"", 1);
        let words = format!("epic-map --cycle 1 --judged {}", judged.display());
        fs::write(&judged, blocked).expect("judged");
        let lines = review.epic.verb(&words).expect("a map");
        assert!(lines.last().expect("a line").ends_with(" incomplete"));
        let why = review
            .epic
            .verb("epic-snapshot --cycle 2")
            .expect_err("blocked");
        assert!(why.contains("1 obligation(s) are blocked"), "{why}");
        fs::write(&judged, whole).expect("judged");
        review.epic.verb(&words).expect("a map");
        // A damaged map can't hide it behind a second key.
        let map = review.dir(1).join("map.json");
        let sound = fs::read_to_string(&map).expect("map");
        let status = "\"status\": \"not_applicable\"";
        assert!(sound.contains(status), "{sound}");
        let twice = format!("\"status\": \"blocked\", {status}");
        fs::write(&map, sound.replacen(status, &twice, 1)).expect("map");
        let why = review
            .epic
            .verb("epic-snapshot --cycle 2")
            .expect_err("a key twice");
        assert!(why.contains("status"), "{why}");
        fs::write(&map, sound).expect("map");
        let main = first.revision(app, "main").expect("main").revision();
        let left = Left {
            place: place(&review.epic.run.epic(), 1),
            revisions: vec![main],
            repairs: Vec::new(),
            disagreements: Vec::new(),
            open: vec![Open {
                item: ItemId::new("1a-1").expect("an item"),
                severity: Severity::Blocking,
                why: "nobody repaired it".to_owned(),
            }],
            gaps: Vec::new(),
        };
        let file = review.dir(1).join("left.json");
        fs::write(&file, record::write(&left).expect("a record")).expect("left");
        review.made_before_a_move(&file);
        let wrong = "the reader takes half of the file";
        review.found_wrong(left.revisions, wrong);
        review.freeze(2, &format!(" --left {}", file.display()));
        let second = review.snapshot(2);
        let carried = second.gathered.carried.iter().map(|it| it.id.to_string());
        let carried: Vec<String> = carried.collect();
        assert_eq!(carried, ["s3-15.no-remainder", "cycle-1.open.1a-1"]);
        assert_eq!(second.gathered.carried[0].what.facts(), [wrong]);
        // The others can still answer what the epic's end asks.
        let earlier: Vec<&str> = second.earlier.iter().map(|it| it.name.as_str()).collect();
        assert_eq!(earlier, [format!("{app}#2"), format!("{lib}#4")]);
        let changes = &second.gathered.changes;
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].pr, review.epic.pr(app, 15));
        let paths: Vec<String> = second.paths().keys().map(ToString::to_string).collect();
        assert_eq!(paths, [tree(app, "a.txt")]);
        let touches: Vec<&str> = second.touches.iter().map(|it| it.name.as_str()).collect();
        assert_eq!(touches, ["letters"]);
        let criteria: Vec<&str> = second.criteria.iter().map(|it| it.id.as_str()).collect();
        let exit = [1, 2].map(|it| format!("{}:exit:{it}", review.epic.run.epic()));
        assert_eq!(criteria, exit);
        let head = |it: &Snapshot| it.revision(app, "main").expect("main").clone();
        assert_eq!(head(&second).start, head(&first).head);
        let map = review.judge(2, none());
        assert_eq!(map.areas[0].interfaces, ["letters"]);
    }
}
