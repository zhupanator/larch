//! Epics whose loop loses its temporary folder (#10677, #10678), by the harness of
//! [`super::whole_epic`]: what the epic needs is in larch's state directory.
#[cfg(test)]
mod lasting_tests {
    use super::super::{
        grand_driver::grand_driver_tests::freeze,
        loop_ledger::loop_ledger_tests::value,
        names,
        phases::phases_tests,
        session_command::session_command_tests::{Host, verb},
        whole_epic::whole_epic_tests::{Find, Plot, Whole, found},
    };
    use crate::implement_epic_commands::{
        Run,
        binding::Pace,
        epic_snapshot, lasting,
        looping::record_answer,
        open_costs, progress, readers, review_anew,
        watching::{cli_costs, prices_of},
    };
    use crate::review_engine_commands::driving::CONVERSATION;
    use larch_core::{
        implement_epic::{
            cost::Pricing, forge::ForgeKind, ledger::loop_key, phases::Position,
            relocation::RELOCATIONS,
        },
        review_engine::{
            conversation::{Charge, Conversation, Execution, State},
            record::{take, write},
        },
    };
    use std::{
        collections::BTreeSet,
        fs,
        os::unix::fs::{PermissionsExt as _, symlink},
        path::{Path, PathBuf},
    };

    const WORDS: &str = "May the hushed name be told?";
    /// The loops' temporary folders after the first one.
    const FOLDERS: [&str; 4] = ["second", "third", "fourth", "fifth"];

    impl Whole {
        /// The session breaks off, the machine loses the loop's temporary folder, and with
        /// `all` what larch's state directory has of the epic too. A new loop has the epic.
        pub(in super::super) fn loses_its_folder(&mut self, next: &'static str, all: bool) {
            let n = self.host.run.session().0;
            self.ends();
            self.forgets(all);
            self.host.looped.folder.set(next);
            (self.host.run, self.handle) = Host::handed(&self.host.looped, n + 1, None);
        }

        fn forgets(&self, all: bool) {
            let place = lasting::of(&self.host.run).expect("a lasting place");
            fs::remove_dir_all(self.host.looped.scratch()).expect("the scratch");
            if all {
                fs::remove_dir_all(place).expect("the records");
            }
        }

        /// A conversation of the epic's review in which the session `key` launched a call
        /// is left with that call open or, if not `open`, so that nobody can read it: what
        /// is told of it, its file, and its text as it was.
        fn leaves_open(&self, key: &str, open: bool) -> (&'static str, PathBuf, String) {
            let mut dirs = vec![lasting::of(&self.host.run).expect("a lasting place")];
            while let Some(dir) = dirs.pop() {
                for one in fs::read_dir(dir).expect("a folder") {
                    let at = one.expect("one").path();
                    if at.is_dir() {
                        dirs.push(at);
                        continue;
                    }
                    let text = fs::read_to_string(&at).expect("a text");
                    if !at.ends_with(CONVERSATION) || !text.contains(key) {
                        continue;
                    }
                    let mut kept: Conversation = take(CONVERSATION, &text).expect("a conversation");
                    let is_of = |one: &Execution| one.session == key;
                    let mut calls = kept.calls.iter_mut();
                    let last = calls.find(|call| call.executions.last().is_some_and(is_of));
                    let Some(call) = last else {
                        continue;
                    };
                    call.state = State::Started;
                    let one = call.executions.last_mut().expect("the launch");
                    (one.ended, one.charge) = (None, Charge::Unknown);
                    let (why, left) = if open {
                        ("isn't settled", write(&kept).expect("its text"))
                    } else {
                        ("of a review, ", "{".to_owned())
                    };
                    fs::write(&at, left).expect("the conversation");
                    return (why, at, text);
                }
            }
            panic!("{key} launched nothing")
        }

        /// All that the forge shows, or showed at any time.
        pub(in super::super) fn public(&self) -> String {
            let forge = &self.host.looped.world.forge;
            let issues = format!("{:?}", forge.state().issues);
            let changes = format!("{:?}", forge.state().changes);
            [issues, changes, forge.state().written.join("\n")].concat()
        }

        /// The operator answers the question `q`, and the next session goes on with that.
        fn is_answered(&mut self, q: &str) {
            let (dir, said) = (self.host.looped.dir(), format!("answer {q}: yes"));
            record_answer(&dir, q, &said, None, &Pace::fake(0)).expect("the answer");
            self.follows();
            let run = self.host.dir();
            verb(&["waiting-settle", "--run", &run, "--reference", q]).expect("settled");
            let lines = self.goes();
            assert_eq!(lines[0], "action end phase-done", "{lines:?}");
            self.closes();
            self.costs_add_up();
            assert!(!self.public().contains("hushed"));
        }
    }

    /// The folder goes four times: while the driver is asked for the map, before the second
    /// cycle, while a check's question is open, and in the third cycle, which reads the
    /// snapshot of the second. Each time the review goes on where it was, with its code in
    /// the new folder, and nothing is done or charged twice.
    fn the_review_goes_on(kind: ForgeKind) {
        let plot = Plot {
            finds: vec![
                found("1-1", "Every order is lost", "lib/s1.ex:1"),
                found("1-1", "Every orderly page is lost", "lib/shop.ex:2"),
                found("1-1", "Every ordered list is lost", "lib/s1.ex:3"),
                found("2-1", "The order of the library is lost", "lib/s1.ex:2"),
                Find {
                    reach: "beside: data: lib/shop.ex:1 drops it",
                    ..found(
                        "@repairs-2",
                        "Every order is lost on both sides",
                        "lib/shop.ex:1",
                    )
                },
            ],
            ..Plot::default()
        };
        let steps = [("s1", names(kind).app, "")];
        let mut whole = Whole::answered("lasting", kind, &steps, plot);
        whole.stops_at("action start @cycle-1.1");
        let of_user = fs::metadata(lasting::of(&whole.host.run).expect("a place"));
        assert_eq!(
            of_user.expect("a folder").permissions().mode() & 0o777,
            0o700
        );
        for (number, next) in [
            "@cycle-2:epic-snapshot-1",
            "after @cycle-2:grand-check-1",
            "@cycle-3:grand-check-1",
            "action end phase-done",
        ]
        .into_iter()
        .enumerate()
        {
            let (_, lost) = whole.host.run.session();
            let open = matches!(number, 1 | 2).then(|| whole.leaves_open(&lost, number == 1));
            whole.loses_its_folder(FOLDERS[number], false);
            let is_open = |whole: &Whole| {
                let all = open_costs::all(&whole.host.looped.dir()).expect("read");
                all.iter().any(|it| it.key == lost)
            };
            assert_eq!(is_open(&whole), open.is_some());
            if let Some((why, file, text)) = open {
                let mark = whole.host.run.read("carried-partial");
                let of_it = format!("carried unread session {lost}: ");
                let told = |it: &str| it.starts_with(&of_it) && it.contains(why);
                assert!(mark.lines().any(told), "{mark}");
                fs::write(file, text).expect("as it was");
                // The next look finds it, and then there is nothing to wait for.
                let run = whole.host.dir();
                verb(&["checkpoint", "--run", &run]).expect("a checkpoint");
                assert!(!is_open(&whole));
                let mark = whole.host.run.read("carried-partial");
                assert!(!mark.lines().any(told), "{mark}");
            }
            // The records are apart from the folder, and the trees are in it.
            let cycle = epic_snapshot::cycle_dir(&whole.host.run, 1);
            assert!(!cycle.starts_with(whole.host.looped.scratch()));
            let trees = epic_snapshot::trees(&whole.host.run, &cycle);
            assert!(trees.starts_with(whole.host.looped.scratch()));
            whole.stops_at(next);
        }
        whole.closes();
        // Those too that a lost session made after its last priced checkpoint (#10696).
        whole.costs_add_up();
        whole.did(&[
            ("search s1 ", 2),
            ("search 1-1 ", 6),
            ("verdict 1-1 ", 2),
            ("check @repairs-1 ", 2),
            ("search 2-1 ", 6),
            ("check @repairs-2 ", 2),
            ("search 3-1 ", 0),
            ("check @repairs-3 ", 2),
        ]);
    }

    #[test]
    fn a_review_outlives_the_folder_of_its_loop_on_github() {
        the_review_goes_on(ForgeKind::GitHub);
    }

    #[test]
    fn a_review_outlives_the_folder_of_its_loop_on_gitlab() {
        the_review_goes_on(ForgeKind::GitLab);
    }

    /// The folder goes while a child is at work (#10696). What the lost session spent on it
    /// is not all known, and each place with the run's sum says from which session on.
    fn the_costs_name_the_lost_session(kind: ForgeKind, next: &'static str) {
        let steps = [("s1", names(kind).app, "")];
        let mut whole = Whole::answered("lasting", kind, &steps, Plot::default());
        whole.stops_at(next);
        let (_, lost) = whole.host.run.session();
        whole.ends();
        whole.forgets(false);
        let looped = &whole.host.looped;
        looped.folder.set(FOLDERS[0]);
        let begun = looped
            .start_limited(&looped.scratch(), None, &[], None, None)
            .expect("loop-start");
        // The new session is known as one with costs to come before it has an agent.
        let keys = || {
            let all = open_costs::all(&whole.host.looped.dir()).expect("read");
            all.into_iter().map(|it| it.key).collect::<Vec<_>>()
        };
        assert_eq!(keys(), [lost.as_str(), value(&begun, "id")]);
        let since = format!("incomplete from session {lost} on");
        let spend: Vec<&str> = value(&begun, "spend").split('\t').collect();
        // It had published none of its costs.
        assert_eq!(spend[0], "?");
        assert_eq!(spend.last(), Some(&since.as_str()));

        let id = (2, value(&begun, "id"));
        (whole.host.run, whole.handle) = Host::loaded(&whole.host.looped, id, 3, None);
        let run = &whole.host.run;
        let mark = run.read("carried-partial");
        let gone = format!(
            "carried unread session {lost}: the panel's calls: a run directory of the session is gone"
        );
        assert!(mark.lines().any(|it| it == gone), "{mark}");
        assert!(
            open_costs::before(run, &looped.dir())
                .expect("read")
                .is_empty()
        );
        let lines = whole.goes();
        assert_eq!(lines[0], "action end phase-done", "{lines:?}");
        let own = whole.host.run.session().1;
        let keys = || {
            let all = open_costs::all(&whole.host.looped.dir()).expect("read");
            all.into_iter().map(|it| it.key).collect::<Vec<_>>()
        };
        // It is one until it has handed back: a last checkpoint can be made again.
        assert_eq!(keys(), [own]);
        whole.closes();
        let end = whole.host.looped.dir().join("session-2.md");
        let end = fs::read_to_string(end).expect("the hand-back");
        assert!(end.contains(&format!("costs {since}: ")), "{end}");
        let summary = whole.host.run.read("summary.md");
        // All launches here come to less than a cent, of which nothing is shown.
        let sum = format!("\n- in all: ?, {since}\n");
        assert!(summary.contains(&sum), "{summary}");
        // The costs of the one that ended are on record.
        assert_eq!(keys(), Vec::<String>::new());
    }

    #[test]
    fn costs_name_a_session_lost_in_a_step_on_github() {
        the_costs_name_the_lost_session(ForgeKind::GitHub, "action start s1.1");
    }

    #[test]
    fn costs_name_a_session_lost_in_a_step_on_gitlab() {
        the_costs_name_the_lost_session(ForgeKind::GitLab, "action start s1.1");
    }

    /// Another `TMPDIR` begins a new loop and loses nothing of the old one: the session
    /// that broke off there at `next` is recorded as one of the same loop is. One whose work
    /// may not have ended is recorded as far as it is known, and looked at again.
    fn another_folder_loses_nothing(kind: ForgeKind, next: &'static str, ended: bool) {
        let steps = [("s1", names(kind).app, "")];
        let mut whole = Whole::answered("lasting", kind, &steps, Plot::default());
        whole.stops_at(next);
        let (_, left) = whole.host.run.session();
        whole.ends();
        whole.host.looped.folder.set(FOLDERS[0]);
        whole.follows();
        let all = open_costs::all(&whole.host.looped.dir()).expect("read");
        assert_eq!(all.iter().all(|it| it.key != left), ended);
        let mark = whole.host.run.read("carried-partial");
        let waits = format!("carried unread session {left}: its work has not ended: ");
        assert_eq!(mark.contains(&waits), !ended, "{mark}");
        let public = whole.public();
        assert!(!public.contains("directory was lost"));
        assert!(!public.contains("a run directory of the session is gone"));
        assert!(public.contains("broke off: recorded by a later session"));
    }

    #[test]
    fn another_folder_loses_nothing_on_github() {
        another_folder_loses_nothing(ForgeKind::GitHub, "@cycle-1:epic-snapshot-1", true);
    }

    #[test]
    fn another_folder_loses_nothing_on_gitlab() {
        another_folder_loses_nothing(ForgeKind::GitLab, "action start s1.1", false);
    }

    /// A session that was lost before its agent began cost nothing, and nobody waits for
    /// what it cost. A register that is a link is refused, and what it leads to stays.
    #[test]
    fn a_session_without_an_agent_has_no_costs_to_come() {
        let steps = [("s1", names(ForgeKind::GitHub).app, "")];
        let mut whole = Whole::answered("lasting", ForgeKind::GitHub, &steps, Plot::default());
        whole.ends();
        let looped = whole.host.looped.clone();
        let start = || looped.start_limited(&looped.scratch(), None, &[], None, None);
        let begun = start().expect("loop-start");
        let lost = value(&begun, "id").to_owned();
        looped.end();
        whole.forgets(false);
        looped.folder.set(FOLDERS[0]);
        let begun = start().expect("loop-start");
        let n = value(&begun, "session").parse().expect("a number");
        (whole.host.run, whole.handle) = Host::loaded(&looped, (n, value(&begun, "id")), 3, None);
        let all = open_costs::all(&looped.dir()).expect("read");
        assert!(all.iter().all(|it| it.key != lost));
        let mark = whole.host.run.read("carried-partial");
        assert!(!mark.contains(&lost), "{mark}");

        let (session, key) = whole.host.run.session();
        let folder = lasting::of(&whole.host.run)
            .expect("a place")
            .join("open-costs");
        let other = looped.scratch().join("other");
        let files = |at: &Path| {
            let all = fs::read_dir(at).expect("a folder");
            let names = all.map(|it| it.expect("one").file_name());
            names.collect::<BTreeSet<_>>()
        };
        let had = files(&folder);
        fs::rename(&folder, &other).expect("moved");
        symlink(&other, &folder).expect("a link");
        let dir = looped.dir();
        assert!(open_costs::all(&dir).is_err());
        assert!(open_costs::begin(&dir, "20260101T000000Z", session).is_err());
        assert!(open_costs::end(&dir, &key).is_err());
        assert_eq!(files(&other), had);
        // Nor does a key lead out of it.
        fs::remove_file(&folder).expect("the link");
        assert!(open_costs::begin(&dir, "../done", session).is_err());
        assert!(open_costs::end(&dir, "../done").is_err());
        // A file that is a link isn't read.
        symlink(other.join(&key), folder.join(&key)).expect("a link");
        assert!(open_costs::all(&dir).is_err());
    }

    /// The review loses its records twice: before its second cycle, and at the check of its
    /// repairs the next time. Nobody is asked. It begins anew with its first cycle each
    /// time, takes no finding for one of a lost review, and the epic closes.
    fn the_review_begins_anew(kind: ForgeKind) {
        let plot = Plot {
            finds: vec![found("1-1", "Every order is lost", "lib/s1.ex:1")],
            ..Plot::default()
        };
        let steps = [("s1", names(kind).app, "")];
        let mut whole = Whole::answered("lasting", kind, &steps, plot);
        let filed = |whole: &Whole| whole.host.run.table().expect("table").steps.len();
        whole.stops_at("@cycle-2:epic-snapshot-1");
        assert_eq!(filed(&whole), 2);
        whole.loses_its_folder(FOLDERS[0], true);
        whole.plot.lock().expect("the plot").finds =
            vec![found("1-1", "Every page is lost", "lib/shop.ex:2")];
        whole.stops_at("after @cycle-1:grand-check-1");
        // It has the same name as the one before, and a child of its own.
        assert_eq!(filed(&whole), 3);
        whole.loses_its_folder(FOLDERS[1], true);
        whole.plot.lock().expect("the plot").finds = Vec::new();
        let lines = whole.stops_at("action end phase-done");
        assert!(!lines.join("\n").contains("question"), "{lines:?}");
        assert_eq!(filed(&whole), 3);
        whole.closes();
        let notes: Vec<String> = (whole.host.run.table().expect("table").steps.iter())
            .map(|step| step.note.clone())
            .collect();
        for review in ["1", "2"] {
            let note = format!("repaired in review {review} C1-R1-F1");
            assert!(notes.iter().any(|it| it.contains(&note)), "{notes:?}");
            let lost = format!("the records of review {review} are gone");
            assert!(whole.public().contains(&lost), "{lost}");
            let said = whole.host.looped.dir();
            let said = fs::read_dir(said)
                .expect("the loop")
                .map(|it| it.expect("a file"));
            let mut said =
                said.filter(|it| it.file_name().to_string_lossy().starts_with("session-"));
            assert!(
                said.any(|it| fs::read_to_string(it.path()).is_ok_and(|it| it.contains(&lost))),
                "{lost}"
            );
        }
        let calls = whole.plot.lock().expect("the plot").calls.clone();
        let searches = calls.iter().filter(|it| it.starts_with("search 1-1 "));
        assert_eq!(searches.count(), 3 * 6, "{calls:?}");
    }

    #[test]
    fn a_review_begins_anew_after_each_loss_on_github() {
        the_review_begins_anew(ForgeKind::GitHub);
    }

    #[test]
    fn a_review_begins_anew_after_each_loss_on_gitlab() {
        the_review_begins_anew(ForgeKind::GitLab);
    }

    /// An epic at `place`, whose first review has searched and made one finding, and what its
    /// records hold is damaged then: nobody can say any more which review they are of.
    fn damaged(kind: ForgeKind, place: &'static str) -> Whole {
        let plot = Plot {
            finds: vec![found("1-1", "Every order is lost", "lib/s1.ex:1")],
            ..Plot::default()
        };
        let steps = [("s1", names(kind).app, "")];
        let whole = Whole::answered("lasting", kind, &steps, plot);
        whole.stops_at(place);
        let folder = epic_snapshot::folder(&whole.host.run);
        fs::remove_file(folder.join("review")).expect("the number");
        fs::remove_dir_all(folder.join("cycle-1")).expect("the cycle");
        whole.plot.lock().expect("the plot").finds = Vec::new();
        whole
    }

    /// The launches of a lost review stay in the sum (#10725), also where the session goes
    /// on and launches the same calls in the next one.
    fn a_lost_review_is_charged(kind: ForgeKind) {
        let whole = damaged(kind, "action wake @cycle-1.2");
        let lines = whole.goes();
        assert_eq!(lines[0], "action end phase-done", "{lines:?}");
        whole.closes();
        whole.costs_add_up();
        let calls = whole.plot.lock().expect("the plot").calls.clone();
        let searches = calls.iter().filter(|it| it.starts_with("search 1-1 "));
        assert_eq!(searches.count(), 2 * 6, "{calls:?}");
    }

    #[test]
    fn a_lost_review_is_charged_on_github() {
        a_lost_review_is_charged(ForgeKind::GitHub);
    }

    #[test]
    fn a_lost_review_is_charged_on_gitlab() {
        a_lost_review_is_charged(ForgeKind::GitLab);
    }

    /// A session is recorded only after its review was set aside, and its own folder is gone:
    /// its launches count, each once, and nobody waits for one that is still open.
    #[test]
    fn launches_that_only_a_lost_review_holds_are_charged_late() {
        let mut whole = damaged(ForgeKind::GitHub, "after @cycle-1:grand-review-2");
        let (_, lost) = whole.host.run.session();
        assert_eq!(whole.host.run.read("reviews-had"), "1\n");
        whole.leaves_open(&lost, true);
        // Nobody can record it for now.
        let place = lasting::of(&whole.host.run).expect("a place");
        let file = place.join("open-costs").join(&lost);
        let number = fs::read_to_string(&file).expect("its number");
        fs::remove_file(&file).expect("its file");
        whole.loses_its_folder(FOLDERS[0], false);
        let run = &whole.host.run;
        let at = progress::of_run(run).expect("read").expect("one").position;
        review_anew::again(run, at).expect("anew");
        let reads = whole.machine.panel.reads().len();
        assert!(whole.charged_once() < reads);
        fs::write(&file, number).expect("as it was");
        whole.ends();
        whole.follows();
        assert!(!file.exists());
        let mark = whole.host.run.read("carried-partial");
        assert!(!mark.contains("isn't settled"), "{mark}");
        assert_eq!(whole.charged_once(), reads);
    }

    /// Nothing is left of a review that the session had: its costs say so, and go on to when
    /// the next review has begun. One that is set aside, or that it never had, lacks nothing.
    #[test]
    fn launches_of_a_review_that_is_gone_are_named() {
        let host = Host::new(ForgeKind::GitHub, &[("a", "")]);
        let (run, folder) = (&host.run, epic_snapshot::folder(&host.run));
        let prices =
            Pricing::Table(prices_of(3, &Run::settings().expect("settings")).expect("prices"));
        let named = || cli_costs(run, &prices).expect("the calls").gaps;
        let begins = |review| {
            phases_tests::in_review(run, review);
            review_anew::begins(run).expect("begun");
        };
        begins(1);
        fs::remove_dir_all(&folder).expect("the records");
        assert_eq!(named(), Vec::<String>::new());
        begins(1);
        review_anew::had(run).expect("had");
        assert_eq!(named(), Vec::<String>::new());
        review_anew::again(run, Position::START).expect("anew");
        begins(2);
        review_anew::had(run).expect("had");
        assert_eq!(named(), Vec::<String>::new());
        fs::remove_dir_all(&folder).expect("the records");
        let gone = "the panel's calls: the records of the epic's review are gone";
        assert_eq!(named(), [gone]);
        review_anew::again(run, Position::START).expect("anew");
        begins(3);
        assert_eq!(named(), [gone]);
        // Records of another review don't stand in for it, wherever they are.
        begins(1);
        phases_tests::in_review(run, 3);
        assert_eq!(named(), [gone]);
        review_anew::again(run, Position::START).expect("anew");
        assert!(folder.with_file_name("epic-review-lost-3").is_dir());
        assert_eq!(named(), [gone]);
        // Those without a number are of the review after the last lost one, whatever an
        // older run of the session says.
        fs::create_dir(&folder).expect("the records");
        assert_eq!(review_anew::present(&folder, || Ok(1)), Ok(Some(4)));
        assert_eq!(review_anew::present(&folder, || Ok(5)), Ok(Some(5)));
        run.write("reviews-had", "1\n2\nx\n").expect("damaged");
        let damaged = named();
        assert!(damaged[0].contains("reviews-had: "), "{damaged:?}");
    }

    /// Records that are there and can't be read are damaged, and not lost. Those of another
    /// review count for nothing.
    #[test]
    fn only_records_that_are_gone_are_lost() {
        let host = Host::new(ForgeKind::GitHub, &[("a", "")]);
        let (run, folder) = (&host.run, epic_snapshot::folder(&host.run));
        let at = Position::START.next()[0];
        let lost = || review_anew::is_lost(run, at);
        phases_tests::in_review(run, 1);
        assert_eq!(review_anew::is_lost(run, Position::START), Ok(false));
        assert_eq!(lost(), Ok(true));
        // An earlier build wrote no number.
        fs::create_dir_all(folder.join("cycle-1")).expect("a cycle");
        assert_eq!(lost(), Ok(false));
        review_anew::begins(run).expect("begun");
        fs::remove_dir(folder.join("cycle-1")).expect("a part");
        assert_eq!(lost(), Ok(false));
        phases_tests::in_review(run, 2);
        assert_eq!(lost(), Ok(true));
        let file = folder.join("review");
        fs::write(&file, "one\n").expect("damaged");
        assert!(lost().expect_err("damaged").contains("names no review"));
        fs::remove_file(&file).expect("none");
        fs::create_dir(&file).expect("a folder");
        lost().expect_err("unreadable");
    }

    /// An epic with one child, in a project that not all its readers can read, and a
    /// question about it that the session asked and nobody has answered.
    fn asked(kind: ForgeKind) -> Whole {
        let lib = names(kind).lib;
        let whole = Whole::answered("lasting", kind, &[("s1", lib, "")], Plot::default());
        let forge = &whole.host.looped.world.forge;
        let mut state = forge.state();
        state
            .settings
            .get_mut(lib)
            .expect("the project")
            .public_files = false;
        drop(state);
        let run = whole.host.dir();
        let ask = [
            "waiting-add",
            "--run",
            &run,
            "--kind",
            "question",
            "--wall",
            "order",
        ];
        verb(&[&ask[..], &["--holds", "s1", "--why", WORDS]].concat()).expect("asked");
        let lines = whole.goes();
        assert_eq!(lines[0], "action end operator", "{lines:?}");
        assert!(whole.public().contains("[words withheld "));
        whole
    }

    fn the_operator_reads_the_words(kind: ForgeKind) {
        let mut whole = asked(kind);
        whole.loses_its_folder(FOLDERS[0], false);
        whole.goes();
        let ended = whole.ends();
        assert!(
            ended[1].ends_with(&format!("\ts1\tWall (order): {WORDS}")),
            "{ended:?}"
        );
        whole.is_answered("q1");
    }

    #[test]
    fn a_question_has_its_words_after_a_new_start_on_github() {
        the_operator_reads_the_words(ForgeKind::GitHub);
    }

    #[test]
    fn a_question_has_its_words_after_a_new_start_on_gitlab() {
        the_operator_reads_the_words(ForgeKind::GitLab);
    }

    /// Nobody is asked what nobody can read, also when the session ends over it, and it
    /// can't be answered. The session takes the question back.
    fn the_session_takes_it_back(kind: ForgeKind) -> Whole {
        let mut whole = asked(kind);
        let (_, key) = whole.host.run.session();
        whole.loses_its_folder(FOLDERS[0], true);
        for _ in 0..2 {
            let lines = whole.stops_at("action judge question:q1").join("\n");
            assert!(!lines.contains("[words withheld"), "{lines}");
            assert!(lines.contains("(withheld: only the machine of the run that asked"));
            let asker = format!("words-lost session {key} asked it");
            assert!(lines.contains(&asker), "{asker}: {lines}");
        }
        // It may be a wall still, so the session decides nothing about it.
        let run = whole.host.dir();
        let alone = ["settle-alone", "--run", &run, "--question", "q1"];
        for how in [&["--decision", "yes"][..], &["--give-up"]] {
            let refused = verb(&[&alone[..], how, &["--why", "why"]].concat());
            let why = refused.expect_err("a wall");
            assert!(why.contains("waits for the operator"), "{why}");
        }
        let dir = whole.host.looped.dir();
        let refused = record_answer(&dir, "q1", "answer q1: yes", None, &Pace::fake(0));
        assert!(refused.expect_err("nobody read it").contains("asks no q1"));
        let ended = whole.ends();
        assert!(!ended.iter().any(|it| it.contains("q1")), "{ended:?}");
        whole.follows();
        whole.stops_at("action judge question:q1");
        whole
    }

    /// As the lines of the question say.
    fn withdraws(whole: &Whole) {
        let run = whole.host.dir();
        let settle = ["waiting-settle", "--run", &run, "--reference", "q1"];
        verb(&[&settle[..], &["--withdrawn", "gone"]].concat()).expect("taken back");
    }

    fn it_was_about_nothing(kind: ForgeKind) {
        let whole = the_session_takes_it_back(kind);
        withdraws(&whole);
        let lines = whole.goes();
        assert_eq!(lines[0], "action end phase-done", "{lines:?}");
        whole.closes();
        whole.costs_add_up();
        assert!(!whole.public().contains("hushed"));
    }

    #[test]
    fn a_question_without_words_is_taken_back_on_github() {
        it_was_about_nothing(ForgeKind::GitHub);
    }

    #[test]
    fn a_question_without_words_is_taken_back_on_gitlab() {
        it_was_about_nothing(ForgeKind::GitLab);
    }

    /// The operator is needed all the same: the session asks in words of its own.
    fn it_is_asked_anew(kind: ForgeKind) {
        const ANEW: &str = "May the name be told, hushed or not?";
        let mut whole = the_session_takes_it_back(kind);
        let run = whole.host.dir();
        let ask = [
            "waiting-add",
            "--run",
            &run,
            "--kind",
            "question",
            "--wall",
            "order",
        ];
        verb(&[&ask[..], &["--holds", "s1", "--why", ANEW]].concat()).expect("asked");
        withdraws(&whole);
        let lines = whole.goes();
        assert_eq!(lines[0], "action end operator", "{lines:?}");
        let ended = whole.ends();
        assert!(
            ended[1].ends_with(&format!("\ts1\tWall (order): {ANEW}")),
            "{ended:?}"
        );
        whole.is_answered("q2");
    }

    #[test]
    fn a_question_without_words_is_asked_anew_on_github() {
        it_is_asked_anew(ForgeKind::GitHub);
    }

    #[test]
    fn a_question_without_words_is_asked_anew_on_gitlab() {
        it_is_asked_anew(ForgeKind::GitLab);
    }

    /// A loop that an earlier larch began keeps its records where they are. What a done
    /// epic left goes a month later, and that of any other stays.
    #[test]
    fn records_stay_where_they_are_until_the_epic_is_long_done() {
        const DAY: i64 = 24 * 60 * 60;
        let host = Host::new(ForgeKind::GitHub, &[("a", "")]);
        let (dir, place) = (host.looped.dir(), lasting::of(&host.run).expect("a place"));
        let key = loop_key("forge.test", host.looped.epic);
        lasting::done(&dir, 1_000).expect("done");
        assert_eq!(lasting::sweep(1_000 + 30 * DAY), [""; 0]);
        assert!(place.is_dir());
        // It goes on after all.
        lasting::begin(&dir, &key).expect("begun");
        assert_eq!(lasting::sweep(1_000 + 31 * DAY), [""; 0]);
        assert!(place.is_dir());
        lasting::done(&dir, 1_000).expect("done");
        assert_eq!(lasting::sweep(1_000 + 31 * DAY), [""; 0]);
        assert!(!place.exists() && place.parent().expect("the epic's").is_dir());
        let older: PathBuf = host.looped.scratch().join("older");
        fs::create_dir_all(epic_snapshot::in_loop(&older)).expect("records");
        lasting::begin(&older, "older").expect("begun");
        assert_eq!(lasting::of_loop(&older), None);
    }
    /// A closed epic whose loop is gone gets its mark too. A removal that was cut short is
    /// finished. What a link leads to, and a folder that is no epic's, stays.
    #[test]
    fn nothing_but_a_done_epics_records_goes() {
        const DAY: i64 = 24 * 60 * 60;
        let host = Host::new(ForgeKind::GitHub, &[("a", "")]);
        let place = lasting::of(&host.run).expect("a place");
        let epic = place.parent().expect("the epic's");
        let state = epic.parent().expect("the state");
        let key = loop_key("forge.test", host.looped.epic);
        fs::remove_dir_all(host.looped.scratch()).expect("the scratch");
        lasting::closed(&key, 1_000).expect("marked");
        // The first time counts.
        lasting::closed(&key, 1_000 + 20 * DAY).expect("marked");
        let apart = host.looped.world.scratch().join("apart");
        let other = state.join("other");
        for dir in [&apart, &other] {
            fs::create_dir_all(dir.join("records")).expect("records");
            fs::write(dir.join("records/done"), "1\n").expect("a mark");
        }
        symlink(&apart, state.join("0".repeat(32))).expect("a link");
        let left = epic.join("records-removed");
        fs::create_dir_all(&left).expect("what is left");
        assert_eq!(lasting::sweep(1_000 + 30 * DAY), [""; 0]);
        assert!(!left.exists() && place.is_dir());
        assert_eq!(lasting::sweep(1_000 + 31 * DAY), [""; 0]);
        assert!(!place.exists());
        assert!(apart.join("records/done").is_file() && other.join("records/done").is_file());
    }

    /// An epic that somebody closed by hand, whose loop is gone: the next start marks its
    /// records, unless a newer larch wrote them.
    #[test]
    fn the_start_of_a_closed_epic_marks_its_records() {
        let whole = asked(ForgeKind::GitHub);
        let done = lasting::of(&whole.host.run).expect("a place").join("done");
        whole.ends();
        let looped = &whole.host.looped;
        fs::remove_dir_all(looped.scratch()).expect("the scratch");
        fs::create_dir_all(looped.scratch()).expect("a new one");
        let set = |from: &str, to: &str| {
            let mut state = looped.world.forge.state();
            let epic = state.issues.get_mut(looped.epic).expect("the epic");
            epic.open = false;
            assert!(epic.body.contains(from), "{}", epic.body);
            epic.body = epic.body.replace(from, to);
            drop(state);
        };
        let starts = || looped.start_limited(&looped.scratch(), None, &[], None, None);
        set("Protocol: 3", "Protocol: 99");
        starts().expect_err("a newer larch's");
        assert!(!done.exists());
        set("Protocol: 99", "Protocol: 3");
        let why = starts().expect_err("it is closed");
        assert!(why.contains("is closed"), "{why}");
        assert!(done.is_file());
    }

    /// What an earlier larch asked at the end of a loop with a mark for its words.
    #[test]
    fn a_saved_question_without_words_takes_no_answer() {
        let whole = asked(ForgeKind::GitHub);
        whole.ends();
        let public = whole.public();
        let at = public.find("[words withheld ").expect("a mark");
        let mark = &public[at..=at + public[at..].find(']').expect("its end")];
        let dir = whole.host.looped.dir();
        let file = dir.join("asked.tsv");
        let saved = fs::read_to_string(&file).expect("the saved rows");
        let saved = saved.replace(WORDS, mark);
        assert!(
            saved.contains(mark) && saved.contains("\tquestion\n"),
            "{saved}"
        );
        let answers = || record_answer(&dir, "q1", "answer q1: yes", None, &Pace::fake(0));
        fs::write(&file, &saved).expect("without words");
        let why = answers().expect_err("nobody read it");
        assert!(why.contains("aren't on this machine"), "{why}");
        // A person's task can have such a name, and is done with an answer.
        fs::write(&file, saved.replace("\tquestion\n", "\tperson\n")).expect("a task");
        let refused = answers().err().unwrap_or_default();
        assert!(!refused.contains("aren't on this machine"), "{refused}");
    }

    /// The loop's file names the epic's own place, and nothing else is taken for it.
    #[test]
    fn a_damaged_name_of_the_place_is_refused() {
        let host = Host::new(ForgeKind::GitHub, &[("a", "")]);
        let (dir, place) = (host.looped.dir(), lasting::of(&host.run).expect("a place"));
        let key = loop_key("forge.test", host.looped.epic);
        let other = place.with_file_name("other").display().to_string();
        let of_other = place.parent().and_then(Path::parent).expect("the state");
        let of_other = of_other.join("0".repeat(32)).join("records");
        for text in ["", "records", &other, &of_other.display().to_string()] {
            fs::write(dir.join("lasting"), format!("{text}\n")).expect("damaged");
            let why = lasting::begin(&dir, &key).expect_err(text);
            assert!(why.contains("doesn't name the records"), "{why}");
        }
        fs::write(dir.join("lasting"), "").expect("damaged");
        let why = epic_snapshot::of_cycle(&host.run, 1).expect_err("no record is lost");
        assert!(why.contains("lasting"), "{why}");
        fs::write(dir.join("lasting"), format!("{}\n", place.display())).expect("put right");
        fs::set_permissions(&place, fs::Permissions::from_mode(0o755)).expect("open");
        lasting::begin(&dir, &key).expect("begun");
        let mode = fs::metadata(&place)
            .expect("the place")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o700);
    }

    /// A link in the place of a folder of the epic leads to what isn't larch's: a loop that
    /// starts there neither goes on nor changes it.
    #[test]
    fn a_link_in_the_place_of_the_records_is_refused() {
        let host = Host::new(ForgeKind::GitHub, &[("a", "")]);
        let (dir, place) = (host.looped.dir(), lasting::of(&host.run).expect("a place"));
        let key = loop_key("forge.test", host.looped.epic);
        let apart = host.looped.world.scratch().join("apart");
        fs::create_dir_all(apart.join("records")).expect("another's");
        for it in [&apart, &apart.join("records")] {
            fs::set_permissions(it, fs::Permissions::from_mode(0o755)).expect("open");
        }
        fs::remove_file(dir.join("lasting")).expect("a loop that names no place");
        let epic = place.parent().expect("the epic's");
        for (link, to) in [
            (place.as_path(), apart.join("records")),
            (epic, apart.clone()),
        ] {
            fs::remove_dir_all(link).expect("the real one");
            symlink(&to, link).expect("a link");
            for refused in [lasting::begin(&dir, &key), lasting::closed(&key, 1)] {
                let why = refused.expect_err("a link");
                assert!(why.contains("is no folder"), "{why}");
            }
            fs::remove_file(link).expect("the link");
            fs::create_dir(link).expect("a real one");
        }
        for it in [&apart, &apart.join("records")] {
            let mode = fs::metadata(it).expect("another's").permissions().mode();
            assert_eq!(mode & 0o777, 0o755);
        }
        assert_eq!(
            fs::read_dir(apart.join("records")).expect("read").count(),
            0
        );
    }

    /// A loop goes on after another one that knows more changes of name, and gets them.
    #[test]
    fn the_longer_history_of_names_wins() {
        let host = Host::new(ForgeKind::GitHub, &[("a", "")]);
        let (dir, place) = (host.looped.dir(), lasting::of(&host.run).expect("a place"));
        let key = loop_key("forge.test", host.looped.epic);
        let line = |from: &str, to: &str| format!("/a\t{from}\t{to}\t7\tdone\n");
        let (one, two) = (line("a/old", "a/new"), line("a/new", "a/newer"));
        let both = format!("{one}{two}");
        let file = |at: &Path| at.join(RELOCATIONS);
        for (own, lasts) in [(&one, &both), (&both, &one), (&both, &both)] {
            fs::write(file(&dir), own).expect("own");
            fs::write(file(&place), lasts).expect("lasting");
            lasting::begin(&dir, &key).expect("begun");
            for at in [&dir, &place] {
                assert_eq!(fs::read_to_string(file(at)).expect("read"), both);
            }
        }
        // The same names of another repository are another change.
        for other in [line("a/old", "a/else"), both.replace("\t7\t", "\t8\t")] {
            fs::write(file(&dir), other).expect("own");
            let why = lasting::begin(&dir, &key).expect_err("they contradict each other");
            assert!(why.contains("other changes of name"), "{why}");
        }
    }

    /// A record of words that can't be read is no lost one: it stays beside the next.
    #[test]
    fn a_damaged_record_of_words_is_kept() {
        let host = Host::new(ForgeKind::GitHub, &[("a", "")]);
        let words = lasting::words(&host.run).dir;
        fs::create_dir_all(&words).expect("a folder");
        let file = words.join(readers::PUBLISHED);
        let aside = words.join(format!("{}.damaged", readers::PUBLISHED));
        for cut in ["[[\"cut", ""] {
            fs::write(&file, cut).expect("damaged");
            readers::confirmed(&host.run, "").expect("confirmed");
            assert_eq!(fs::read_to_string(&aside).expect("kept"), cut);
        }
    }

    /// A tree that git has not checked out whole, or at another commit, doesn't count.
    #[test]
    fn a_tree_counts_once_it_is_at_its_commit() {
        let host = Host::new(ForgeKind::GitHub, &[("a", "")]);
        let (snapshot, _) = freeze(&host);
        assert!(epic_snapshot::is_frozen(&host.run, 1).expect("read"));
        let cycle = epic_snapshot::cycle_dir(&host.run, 1);
        let tree = snapshot.revisions[0].tree();
        let head = epic_snapshot::trees(&host.run, &cycle)
            .join(tree)
            .join(".git/HEAD");
        for text in ["ref: refs/heads/main\n", ""] {
            fs::write(&head, text).expect("another head");
            assert!(!epic_snapshot::is_frozen(&host.run, 1).expect("read"));
        }
    }
}
