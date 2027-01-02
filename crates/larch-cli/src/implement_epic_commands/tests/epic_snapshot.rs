//! The frozen snapshot of an epic and its map (#9562), on both fake forges and
//! real repositories.
#[cfg(test)]
pub(super) mod epic_snapshot_tests {
    use super::super::{
        block_on, grand_findings::grand_findings_tests::finding, landed::landed_tests::Epic, names,
        phases::phases_tests,
    };
    use crate::implement_epic_commands::{
        epic_check::{Frozen, with_messages},
        epic_snapshot::{self, and_left, folder},
        grand_findings,
        lifting::loop_dir,
        programs::set_test_programs,
        progress,
    };
    use crate::review_engine_commands::{
        grand::judged_map,
        grand_tests::review_engine_grand_tests::leave,
        keeping::{Keeper, REVIEWS},
    };
    use larch_core::{
        implement_epic::{
            epic_snapshot::{
                Carried, Handed, Role, Snapshot, Source,
                map::{Answer, Interface, Judged, Kind, Map, inventory},
                place, renamed, tree_name,
            },
            forge::{AccessTier, Branch, Comment, ForgeKind},
            going_on::{Harm, Repaired, Verified, check_place},
            grand_review::{Findings, New},
            landed::Landed,
            table::{StateTable, Step, StepKind},
        },
        review_engine::{
            evidence::unit_name,
            ledger::{Covered, Excluded, Kind as Why, Status},
            left::{Left, Open},
            record,
            subject::{Commit, Digest, ItemId, Place, Revision, Severity, Unit},
        },
    };
    use larch_test_support::{RecordedGit, git};
    use std::{
        collections::{BTreeMap, BTreeSet},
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

        /// Whether everyone `can` read `project`.
        fn everyone_reads(&self, project: &str, can: bool) {
            let mut state = self.epic.looped.world.forge.state();
            let settings = state.settings.get_mut(project).expect("project");
            (settings.public_files, settings.public_items) = (can, can);
            drop(state);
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
                noted: Vec::new(),
                place: check_place(&run.epic(), 1),
                revisions,
                repairs: vec![Repaired {
                    step: "s3-15".to_owned(),
                    prs: vec![self.epic.pr(self.projects().0, 15)],
                    boundaries: Vec::new(),
                    private: false,
                }],
                conditions: Vec::new(),
                new: New::default(),
                left: vec![Harm {
                    defect: ItemId::new("s3-15.no-remainder").expect("an item"),
                    severity: Severity::Critical,
                    private: false,
                    findings: Vec::new(),
                    why: wrong.to_owned(),
                    prs: Vec::new(),
                    older: false,
                    unshown: false,
                    due: None,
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
            fs::write(&file, &text).expect("judged");
            self.mapped(cycle, &text)
        }

        /// The map of the cycle as `judged`, kept as the driver's answer is.
        fn mapped(&self, cycle: u8, judged: &str) -> Map {
            let (dir, snapshot) = (self.dir(cycle), self.snapshot(cycle));
            let id = Digest::of(&record::write(&snapshot).expect("a snapshot"));
            let map = judged_map(judged, &snapshot, &id, &self.trees(cycle)).expect("a map");
            let text = record::write(&map).expect("a map");
            fs::write(dir.join("map.json"), text).expect("map");
            map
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
            let shared = loop_dir(run).expect("the loop");
            fs::write(shared.join("relocations.tsv"), line).expect("a move");
            fs::remove_file(dir.join("said.txt")).expect("said");
            let lines = self.freeze(1, "");
            assert_eq!(
                value(&lines, "what the freeze said "),
                "is lost: no said.txt"
            );
            assert_eq!(value(&lines, "snapshot "), format!("{id} complete"));
            assert!(self.trees(1).join(tree_name(old, "main")).is_dir());
        }

        fn trees(&self, cycle: u8) -> PathBuf {
            let run = &self.epic.run;
            epic_snapshot::trees(run, &epic_snapshot::cycle_dir(run, cycle))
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

        // Each file has a reader, which docs/implement-epic.md names.
        let files = fs::read_dir(review.dir(1)).expect("the folder");
        let names = files.map(|it| it.expect("a file").file_name().into_string());
        let mut names: Vec<_> = names.map(|it| it.expect("a name")).collect();
        names.sort();
        let expected = [
            "changes",
            "items.tsv",
            "said.txt",
            "snapshot.id",
            "snapshot.json",
            "sources",
            "to-judge.json",
        ];
        assert_eq!(names, expected);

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
        let map = review.judge(1, none());
        assert_eq!(map.areas.len(), 1);
        assert_eq!(map.areas[0].obligations.len(), map.ledger.obligations.len());

        // The branches move on, and the clones are gone.
        epic.on_main(app, "other", &[("a.txt", "z\n")]);
        let dir = review.dir(1);
        fs::remove_dir_all(review.trees(1)).expect("trees");
        fs::remove_dir_all(dir.join("changes")).expect("patches");
        let questions = dir.join("to-judge.json");
        let asked = fs::read_to_string(&questions).expect("questions");
        fs::remove_file(&questions).expect("questions");
        let lines = review.freeze(1, "");
        assert_eq!(value(&lines, "snapshot "), id);
        assert_eq!(review.snapshot(1), snapshot);
        assert_eq!(fs::read_to_string(&questions).expect("again"), asked);
        for (tree, head) in trees.iter().zip([&at_app, &at_lib]) {
            let there = git(&review.trees(1).join(tree), &["rev-parse", "HEAD"]);
            assert_eq!(there, *head);
        }
        let file = format!("{}+12.patch", app.replace('/', "~"));
        let patch = fs::read_to_string(dir.join("changes").join(file)).expect("a patch");
        assert!(patch.contains("\n+e2"), "{patch}");

        // One that broke off on its branch, at that very commit, is made again.
        let broken = review.trees(1).join(&trees[0]).join(".git");
        fs::write(broken.join("refs/heads/main"), format!("{at_app}\n")).expect("a branch");
        fs::write(broken.join("HEAD"), "ref: refs/heads/main\n").expect("on it");
        assert!(!epic_snapshot::is_frozen(&epic.run, 1).expect("read"));
        review.freeze(1, "");
        assert!(epic_snapshot::is_frozen(&epic.run, 1).expect("read"));

        // What can't be made again is named, and the id is the same.
        fs::remove_dir_all(review.trees(1).join(&trees[1])).expect("tree");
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

    /// The record that `/epic` keeps in an epic, of a leaf whose repository has
    /// another name now.
    fn epic_record(kind: ForgeKind) -> String {
        let page = match kind {
            ForgeKind::GitHub => "issues",
            ForgeKind::GitLab => "-/issues",
        };
        let url = format!("https://forge.test/gone/app/{page}/70");
        let record = format!("{{\"leaves\":[{{\"title\":\"After #71\",\"url\":\"{url}\"}}]}}");
        larch_core::with_epic_proposal_block("", &record).expect("a record")
    }

    /// #10615: what `/epic` records in an epic, in a child that is an epic and in one
    /// that is named, names no issue and is no item. A damaged record is text.
    fn the_record_of_epic_is_no_text(kind: ForgeKind) {
        let review = Review::landed(kind);
        let (app, _) = review.projects();
        let epic = review.epic.run.epic();
        let group = app.split_once('/').expect("a group").0;
        let (child, named) = match kind {
            ForgeKind::GitHub => (format!("{app}#2"), format!("{app}#9")),
            ForgeKind::GitLab => (format!("{group}&8"), format!("{group}&7")),
        };
        if kind == ForgeKind::GitHub {
            review.issue(&named, |it| "[EPIC] More".clone_into(&mut it.title));
        }
        let record = epic_record(kind);
        let sources = [&epic, &child, &named];
        for name in sources {
            review.issue(name, |it| {
                it.body = format!("{}\n{record}\nWritten after it.\n", it.body);
            });
        }
        // A damaged one stays, and what it names is asked for.
        let cut = record.replace("}]}", "");
        review.issue(&epic, |it| it.body = it.body.replace(&record, &cut));
        let lines = review.freeze(1, "");
        assert!(
            lines
                .iter()
                .any(|it| it.starts_with("left-out gone/app#70")),
            "{lines:?}"
        );
        let whole = review.snapshot(1).gathered.sources;
        let whole = whole.iter().find(|it| it.role == Role::Epic);
        assert!(whole.expect("the epic").body.contains(&cut));

        review.issue(&epic, |it| it.body = it.body.replace(&cut, &record));
        let lines = review.freeze(1, "");
        assert!(
            lines.last().expect("a line").ends_with(" complete"),
            "{lines:?}"
        );
        let snapshot = review.snapshot(1);
        for name in sources {
            let mut all = snapshot.gathered.sources.iter();
            let source = all.find(|it| it.reference == *name).expect("a source");
            assert!(!source.body.contains("larch:epic-proposal"), "{name}");
            assert!(source.body.ends_with("\n\nWritten after it.\n"), "{name}");
        }
        let items = fs::read_to_string(review.dir(1).join("items.tsv")).expect("items");
        assert!(items.contains("Written after it."), "{items}");
        assert!(!items.contains("leaves"), "{items}");
    }

    #[test]
    fn the_record_of_epic_is_no_text_on_github() {
        the_record_of_epic_is_no_text(ForgeKind::GitHub);
    }

    #[test]
    fn the_record_of_epic_is_no_text_on_gitlab() {
        the_record_of_epic_is_no_text(ForgeKind::GitLab);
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

    /// What each cycle and check of a lost review posted is an item of the new one (#10677).
    #[test]
    fn what_a_lost_review_left_open_is_carried_into_the_new_one() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let review = Review::new(kind);
            let (app, _) = review.projects();
            let (run, forge) = (&review.epic.run, &*review.epic.looped.world.forge);
            phases_tests::in_review(run, 1);
            let commit = |digit: &str| Commit::new(&digit.repeat(40)).expect("commit");
            let mut step = review.epic.step_in(app, "s2", StepKind::Issue, &[]);
            step.issue = Some(format!("{app}#2"));
            run.save_table(&StateTable::new(vec![step])).expect("table");
            let units = [
                Unit::Epic { cycle: 1 },
                Unit::Epic { cycle: 2 },
                Unit::Repairs {
                    cycle: 2,
                    check: "repairs-2".to_owned(),
                },
            ];
            for (at, unit) in units.into_iter().enumerate() {
                let defect = format!("C1-R1-B00{}", at + 1);
                let record = Findings {
                    place: Place {
                        subject: run.epic(),
                        unit,
                        round: 1,
                    },
                    review: None,
                    project: app.to_owned(),
                    revisions: vec![Revision {
                        of: format!("{}@main", app.replace('/', "~")),
                        base: commit("a"),
                        head: commit("b"),
                    }],
                    findings: vec![finding(1, &defect, "it is lost")],
                };
                let keeper = Keeper {
                    root: &folder(run).join(REVIEWS),
                    subject: &record.place.subject,
                    unit: &record.place.unit,
                };
                block_on(grand_findings::publish(forge, run, &keeper, &record)).expect("posted");
            }
            progress::again(run).expect("anew");
            review.freeze(1, "");
            let all = review.snapshot(1).gathered.carried;
            assert_eq!(all.len(), 3, "{all:?}");
            assert!(all.iter().all(|it| it.step.is_none()));
        }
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
        "Other words.\n\n## Changed interfaces\n\n- `run` takes `--x`\n"
            .clone_into(&mut state.changes.get_mut(&two).expect("12").description);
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
        let gathered = review.snapshot(1).gathered;
        // The map is made of the interfaces that the PR names now.
        let named = gathered.changes.iter().find(|it| it.pr == two);
        let named: Vec<&str> = (named.expect("12").said.iter())
            .map(|it| it.text.as_str())
            .collect();
        assert_eq!(named, ["- `run` takes `--x`"]);
        let sources = gathered.sources;
        assert_eq!(
            sources.iter().filter(|it| it.role == Role::Control).count(),
            1
        );
    }

    /// An issue of another project is read only where everyone can read it, and the
    /// snapshot names what not everyone in each project can read.
    #[test]
    fn a_snapshot_tells_what_not_everyone_can_read() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let review = Review::landed(kind);
            let (app, lib) = review.projects();
            let forge = &review.epic.looped.world.forge;
            let group = app.split_once('/').expect("a group").0;
            let (open, closed) = (format!("{group}/open"), format!("{group}/closed"));
            // Nobody has its text, and its project's name is a special one.
            let gone = if kind == ForgeKind::GitHub {
                format!("{group}/.github")
            } else {
                format!("{group}/gone")
            };
            forge.add_project(&gone);
            for project in [&open, &closed] {
                forge.add_project(project);
                forge.add_issue(&format!("{project}#9"), "Limits", "Its limits.\n");
            }
            let mut state = forge.state();
            for project in [&closed, &gone, &lib.to_owned()] {
                let settings = state.settings.get_mut(project).expect("project");
                (settings.public_files, settings.public_items) = (false, false);
            }
            drop(state);
            review.issue(&format!("{app}#3"), |it| {
                it.body = format!("After {open}#9, {closed}#9 and {gone}#9.\n");
            });
            let lines = review.freeze(1, "");
            for name in [&closed, &gone] {
                let left = format!("left-out {name}#9: ");
                assert!(lines.iter().any(|it| it.starts_with(&left)), "{lines:?}");
            }
            let snapshot = review.snapshot(1);
            let sources = &snapshot.gathered.sources;
            let is_read = |name: &str| sources.iter().any(|it| it.reference == name);
            assert!(is_read(&format!("{open}#9")) && !is_read(&format!("{closed}#9")));
            assert!(
                snapshot.closed.contains(&format!("{lib}#4")),
                "{:?}",
                snapshot.closed
            );
            assert!(!snapshot.closed.contains(&format!("{app}#3")));
            // Nobody knows who can read a group's epic.
            let epic = review.epic.run.epic();
            assert_eq!(snapshot.closed.contains(&epic), epic.contains('&'));
        }
    }

    /// A project where the epic has a PR is one of its own, though no step's issue is there.
    #[test]
    fn a_project_with_a_pr_alone_is_of_the_epic() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let mut review = Review::landed(kind);
            let (app, lib) = review.projects();
            let source = format!("{lib}#4");
            review.issue(&source, |it| it.parent = None);
            for step in &mut review.steps {
                step.issue = Some(format!("{app}#3"));
            }
            review.epic.save(review.steps.clone());
            review.issue(&format!("{app}#3"), |it| {
                it.body = format!("After {source}.\n");
            });
            let mut state = review.epic.looped.world.forge.state();
            let settings = state.settings.get_mut(lib).expect("project");
            (settings.public_files, settings.public_items) = (false, false);
            drop(state);
            let lines = review.freeze(1, "");
            let snapshot = review.snapshot(1);
            let mut sources = snapshot.gathered.sources.iter();
            assert!(sources.any(|it| it.reference == source), "{lines:?}");
        }
    }

    /// What somebody else did to a line of the epic is there as context, with its patch.
    #[test]
    fn a_later_edit_of_others_is_frozen_with_its_patch() {
        let review = Review::landed(ForgeKind::GitHub);
        let app = review.projects().0;
        let commit = review
            .epic
            .on_main(app, "other", &[("src/one.txt", "theirs\n")]);
        review.freeze(1, "");
        let snapshot = review.snapshot(1);
        assert_eq!(snapshot.later.len(), 1);
        let later = &snapshot.later[0];
        assert_eq!(
            (later.commit.as_str(), &*later.relation),
            (&*commit, "edits")
        );
        assert_eq!(later.same_lines, [review.epic.pr(app, 11)]);
        let patch = review.dir(1).join("changes").join(later.patch());
        let patch = fs::read_to_string(patch).expect("the patch");
        assert!(patch.contains("\n+theirs"), "{patch}");
    }

    /// A branch that was deleted after its landings were recorded is read at the last
    /// commit that the epic saw there, and the landings stay known.
    #[test]
    fn a_branch_that_is_gone_is_frozen_where_it_was_seen() {
        let review = Review::landed(ForgeKind::GitHub);
        let app = review.projects().0;
        let seen = review.epic.git(app, &["rev-parse", "main"]);
        let known = review.epic.landed();
        let mut state = review.epic.looped.world.forge.state();
        state.branches.remove(&format!("{app}:main"));
        drop(state);
        review.freeze(1, "");
        let snapshot = review.snapshot(1);
        assert_eq!(snapshot.missing, []);
        let main = snapshot.revision(app, "main").expect("main");
        assert_eq!(main.head.as_str(), seen);
        assert_eq!(review.epic.landed().landings, known.landings);
    }

    /// The map that a cycle's reviewers read stays that cycle's map (#9563).
    #[test]
    fn a_map_that_was_not_read_starts_no_cycle() {
        let review = Review::landed(ForgeKind::GitHub);
        review.judge(1, none());
        let of = |name: &str| review.dir(1).join(name);
        let map = fs::read_to_string(of("map.json")).expect("map");
        let read = map.replace("it is settled elsewhere", "it is settled there");
        assert_ne!(read, map);
        fs::write(of("map-read.json"), &read).expect("the copy");
        let next = || review.epic.verb("epic-snapshot --cycle 2");
        let why = next().expect_err("another map");
        assert!(why.contains("is not the map that"), "{why}");
        fs::write(of("map-read.json"), "{}").expect("the copy");
        assert!(next().is_err(), "a damaged copy");
        // A round began, and nothing says what its reviewers read.
        fs::remove_file(of("map-read.json")).expect("removed");
        fs::create_dir(of("round-1")).expect("a round");
        let why = next().expect_err("no copy");
        assert!(why.contains("map-read.json is gone"), "{why}");
    }

    /// What the first cycle lacks refuses the second one.
    fn no_second_cycle_yet(review: &Review) {
        let why = review
            .epic
            .verb("epic-snapshot --cycle 2")
            .expect_err("no rest");
        assert!(why.contains("cycle 1 has no round"), "{why}");
        // A map with something that nobody examined is none.
        let judged = review.dir(1).join("judged.json");
        let whole = fs::read_to_string(&judged).expect("judged");
        let blocked = whole.replacen("\"not_applicable\"", "\"blocked\"", 1);
        review.mapped(1, &blocked);
        let why = review
            .epic
            .verb("epic-snapshot --cycle 2")
            .expect_err("blocked");
        assert!(why.contains("1 obligation(s) are blocked"), "{why}");
        review.mapped(1, &whole);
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
    }

    /// What a child's review left without a repair stays known in the next cycle.
    fn leaves_something(review: &Review, first: &mut Snapshot) {
        first.gathered.leaves = vec![leave("s1.leave.R1-B002", "An empty name passes")];
        let text = record::write(first).expect("a record");
        let dir = review.dir(1);
        fs::write(dir.join("snapshot.json"), &text).expect("the snapshot");
        fs::write(dir.join("snapshot.id"), Digest::of(&text).as_str()).expect("its id");
        fs::remove_file(dir.join("to-judge.json")).expect("the questions");
    }

    /// Acceptance 3, as #10655 changed it: the second cycle searches the whole epic again,
    /// each landing and interface of it, and asks every criterion of the epic's end. What
    /// the first one settled already is not asked again.
    fn a_second_cycle(kind: ForgeKind) {
        let mut review = Review::landed(kind);
        let (app, lib) = review.projects();
        let early = review.epic.verb("epic-snapshot --cycle 2");
        let why = early.expect_err("no first");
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
        // An issue that not everyone can read, until the second cycle.
        let apart = format!("{}/apart", app.split_once('/').expect("a group").0);
        let forge = &review.epic.looped.world.forge;
        forge.add_project(&apart);
        forge.add_issue(&format!("{apart}#9"), "Limits", "Its limits.\n");
        review.everyone_reads(&apart, false);
        review.issue(&format!("{app}#3"), |it| {
            it.body = format!("{}\nAs in {apart}#9.\n", it.body);
        });
        let mut first = review.snapshot(1);
        leaves_something(&review, &mut first);
        review.everyone_reads(&apart, true);
        review.judge(1, Answer::Found(both));

        review.land(app, 3, 15, &[("a.txt", "a\nb\nc\ne5\n")]);
        no_second_cycle_yet(&review);
        let main = first.revision(app, "main").expect("main").revision();
        let left = Left {
            place: place(&review.epic.run.epic(), 1),
            revisions: vec![main],
            repairs: Vec::new(),
            disagreements: Vec::new(),
            // The second is what the check below left: a cycle hands on all its harms.
            open: ["1a-1", "s3-15.no-remainder"]
                .map(|item| Open {
                    item: ItemId::new(item).expect("an item"),
                    severity: Severity::Blocking,
                    why: "nobody repaired it".to_owned(),
                    changed: Vec::new(),
                })
                .to_vec(),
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
        assert_eq!(second.gathered.leaves, first.gathered.leaves);
        let prs = |it: &Snapshot| -> BTreeSet<String> {
            let changes = it.gathered.changes.iter();
            changes.map(|it| it.pr.clone()).collect()
        };
        let mut whole = prs(&first);
        whole.insert(review.epic.pr(app, 15));
        assert_eq!(prs(&second), whole);
        for change in &second.gathered.changes {
            let patch = review.dir(2).join("changes").join(change.patch());
            assert_eq!(patch.exists(), change.patched().is_some(), "{}", change.pr);
        }
        let known = second.paths();
        for path in first.paths().keys() {
            assert!(known.contains_key(path), "{path}");
        }
        let commits = |it: &Snapshot| -> Vec<Commit> {
            let later = it.later.iter();
            later.map(|it| it.commit.clone()).collect()
        };
        assert!(
            commits(&first)
                .iter()
                .all(|it| commits(&second).contains(it))
        );
        let touches: Vec<&str> = second.touches.iter().map(|it| it.name.as_str()).collect();
        assert_eq!(touches, ["letters", "words"]);
        let criteria: Vec<&str> = second.criteria.iter().map(|it| it.id.as_str()).collect();
        let exit = [1, 2].map(|it| format!("{}:exit:{it}", review.epic.run.epic()));
        assert_eq!(criteria, exit);
        let head = |it: &Snapshot| it.revision(app, "main").expect("main").clone();
        assert_eq!(head(&second).start, head(&first).start);
        // What an unchanged child names is read again, and no map accounts for it twice.
        let source = |it: &Source| it.reference.clone();
        let sources = |it: &Snapshot| it.gathered.sources.iter().map(source).collect();
        let mut read: BTreeSet<String> = sources(&first);
        assert!(read.insert(format!("{apart}#9")));
        assert_eq!(sources(&second), read);
        let other = format!("{app}#9:title");
        let asks = |it: &Snapshot| inventory(it, "").items().iter().any(|it| it.id == other);
        assert_eq!([asks(&first), asks(&second)], [true, false]);
        let map = review.judge(2, none());
        assert_eq!(map.areas[0].interfaces, ["letters", "words"]);
    }

    #[test]
    fn a_second_cycle_reads_the_whole_epic_on_github() {
        a_second_cycle(ForgeKind::GitHub);
    }

    #[test]
    fn a_second_cycle_reads_the_whole_epic_on_gitlab() {
        a_second_cycle(ForgeKind::GitLab);
    }

    /// What was decided in a comment stands below the issue's text, and the map accounts for
    /// it. What larch wrote there itself is no requirement, and can be a judgment. What
    /// somebody wrote who can't write to the project decides nothing.
    #[test]
    fn a_decision_in_a_comment_is_read() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let review = Review::landed(kind);
            let (app, _) = review.projects();
            let (epic, child) = (review.epic.run.epic(), format!("{app}#2"));
            let other = format!("{app}#40");
            let bare = review.snapshot(1);
            let says = |body: &str, time: &str| Comment {
                id: time.to_owned(),
                author: "operator".to_owned(),
                author_id: "7".to_owned(),
                trusted: true,
                body: body.to_owned(),
                created_at: time.to_owned(),
                system: false,
                internal: false,
            };
            let review = Review::landed(kind);
            let forge = &review.epic.looped.world.forge;
            forge.set_tier(app, "operator", AccessTier::Write);
            forge.add_issue(&other, "The format", "One line.\n");
            let outside = Comment {
                author: "reader".to_owned(),
                author_id: "8".to_owned(),
                trusted: false,
                ..says("It is wrong.", "2026-01-02")
            };
            for name in [&epic, &child] {
                review.issue(name, |it| {
                    it.comments = vec![
                        says("Keep two copies.\n\n```", "2026-01-01"),
                        says("<!-- implement-epic:x -->\nIt is wrong.", "2026-01-02"),
                        says(
                            "The /implement-epic plan changed:\n\nIt is wrong.",
                            "2026-01-02",
                        ),
                        says("It is wrong. (/implement-epic)", "2026-01-02"),
                        says("It is wrong.\n\n<!-- implement-epic:y -->", "2026-01-02"),
                        says(
                            "<!--  larch:clarify-response id=1 -->\nNo: keep one copy, as in #40.\n\n```\nx\n```\n<!-- implement-epic:z -->",
                            "2026-01-03",
                        ),
                        outside.clone(),
                        Comment {
                            internal: true,
                            ..says("It is wrong.", "2026-01-03")
                        },
                    ];
                });
            }
            // Where nobody can tell who may write, nothing is taken for outside.
            let failing = |is: bool| {
                let mut state = forge.state();
                state.failing.clear();
                state.failing.extend(is.then(|| "access_level".to_owned()));
            };
            failing(true);
            let lines = review.freeze(1, "");
            let end = lines.last().expect("a line");
            assert!(end.ends_with(" incomplete"), "{lines:?}");
            failing(false);
            let lines = review.freeze(1, "");
            let told = lines.iter().filter(|it| it.starts_with("outside ")).count();
            assert_eq!(told, 2, "{lines:?}");
            let told = lines
                .iter()
                .filter(|it| it.starts_with("internal "))
                .count();
            assert_eq!(told, 2, "{lines:?}");
            let snapshot = review.snapshot(1);
            assert_eq!(snapshot.criteria, bare.criteria);
            let mut sources = snapshot.gathered.sources.iter();
            assert!(sources.any(|it| it.reference == other), "{lines:?}");
            let inventory = inventory(&snapshot, "");
            let items: Vec<&str> = inventory.items().iter().map(|it| it.id.as_str()).collect();
            for name in [&epic, &child] {
                let of = |it: &Snapshot| -> Source {
                    let mut all = it.gathered.sources.iter();
                    all.find(|it| it.reference == *name)
                        .expect("a source")
                        .clone()
                };
                let source = of(&snapshot);
                assert_ne!(source.digest, of(&bare).digest);
                let file = review.dir(1).join("sources").join(source.file());
                let text = fs::read_to_string(file).expect("its text");
                let at = |words: &str| text.find(words);
                assert!(at(&source.body) < at("Keep two copies."), "{text}");
                assert!(at("Keep two copies.") < at("No: keep one copy, "), "{text}");
                assert_eq!(at("It is wrong."), None);
                for item in ["1:body:1", "2:body:2"] {
                    let item = format!("{name}:comment:{item}");
                    assert!(items.contains(&item.as_str()), "{item}");
                }
            }
        }
    }

    /// An item that nobody could examine comes back by its own name, also when the
    /// review that left it is read again.
    #[test]
    fn an_item_that_is_read_again_is_there_once() {
        let item = |id: &str| Carried {
            id: ItemId::new(id).expect("an item"),
            step: None,
            prs: Vec::new(),
            what: Handed::Named(id.to_owned()),
            demands: None,
        };
        let mut all = vec![item("s1.gap.1")];
        and_left(&mut all, &[item("s1.gap.1"), item("cycle-1.open.1a-1")]);
        assert_eq!(all, [item("s1.gap.1"), item("cycle-1.open.1a-1")]);
    }

    /// A snapshot of an older build has no commit messages: a check says so of each PR.
    #[test]
    fn a_check_tells_what_an_older_snapshot_lacks() {
        let review = Review::landed(ForgeKind::GitHub);
        let mut snapshot = review.snapshot(1);
        snapshot.told.clear();
        let frozen = Frozen {
            revisions: Vec::new(),
            changes: Vec::new(),
            trees: PathBuf::new(),
            moves: 0,
        };
        let mut described = BTreeMap::new();
        let landed = Landed::default();
        with_messages(&mut described, Some(&snapshot), (&landed, &frozen)).expect("their words");
        let all: Vec<&String> = described.keys().collect();
        let prs = snapshot.gathered.changes.iter().map(|it| &it.pr);
        let prs: BTreeSet<&String> = prs.collect();
        assert_eq!(all, prs.into_iter().collect::<Vec<_>>());
        for text in described.values() {
            assert!(text.contains("\n# Its commits "), "{text}");
        }
    }
}
