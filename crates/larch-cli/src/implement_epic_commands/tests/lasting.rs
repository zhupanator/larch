//! Epics whose loop loses its temporary folder (#10677, #10678), by the harness of
//! [`super::whole_epic`]: what the epic needs is in larch's state directory.
#[cfg(test)]
mod lasting_tests {
    use super::super::{
        names,
        session_command::session_command_tests::{Host, verb},
        whole_epic::whole_epic_tests::{Plot, Whole, found},
    };
    use crate::implement_epic_commands::{
        binding::Pace, epic_snapshot, lasting, looping::record_answer,
    };
    use larch_core::implement_epic::forge::ForgeKind;
    use std::{fs, os::unix::fs::PermissionsExt as _, path::PathBuf};

    const WORDS: &str = "May the hushed name be told?";

    impl Whole {
        /// The session breaks off, the machine loses the loop's temporary folder, and with
        /// `all` what larch's state directory has of the epic too. A new loop has the epic.
        fn loses_its_folder(&mut self, all: bool) {
            let n = self.host.run.session().0;
            self.ends();
            self.forgets(all);
            (self.host.run, self.handle) = Host::handed(&self.host.looped, n + 1, None);
        }

        fn forgets(&self, all: bool) {
            let place = lasting::of(&self.host.run).expect("a lasting place");
            fs::remove_dir_all(self.host.looped.scratch()).expect("the scratch");
            if all {
                fs::remove_dir_all(place).expect("the records");
            }
        }

        /// All that the forge shows.
        fn public(&self) -> String {
            let forge = &self.host.looped.world.forge;
            let issues = format!("{:?}", forge.state().issues);
            issues + &format!(" {:?}", forge.state().changes)
        }
    }

    /// The first cycle's repairs landed when the folder goes: the second cycle follows,
    /// and nothing of the first is done again.
    fn the_next_cycle_follows(kind: ForgeKind) {
        let plot = Plot {
            finds: vec![
                found("1-1", "Every order is lost", "lib/s1.ex:1"),
                found("1-1", "Every orderly page is lost", "lib/shop.ex:2"),
                found("1-1", "Every ordered list is lost", "lib/s1.ex:3"),
            ],
            ..Plot::default()
        };
        let steps = [("s1", names(kind).app, "")];
        let mut whole = Whole::answered("lasting", kind, &steps, plot);
        whole.stops_at("@cycle-2:epic-snapshot-1");
        let of_user = fs::metadata(lasting::of(&whole.host.run).expect("a place"));
        assert_eq!(
            of_user.expect("a folder").permissions().mode() & 0o777,
            0o700
        );
        whole.loses_its_folder(false);
        // The records are apart from the folder, and the trees are in it.
        let cycle = epic_snapshot::cycle_dir(&whole.host.run, 1);
        assert!(!cycle.starts_with(whole.host.looped.scratch()));
        let trees = epic_snapshot::trees(&whole.host.run, &cycle);
        assert!(trees.starts_with(whole.host.looped.scratch()));
        let lines = whole.goes();
        assert_eq!(lines[0], "action end phase-done", "{lines:?}");
        whole.closes();
        whole.did(&[
            ("search s1 ", 2),
            ("search 1-1 ", 7),
            ("sort 1-1 ", 1),
            ("check @repairs-1 ", 2),
            ("search 2-1 ", 7),
        ]);
    }

    #[test]
    fn a_review_outlives_the_folder_of_its_loop_on_github() {
        the_next_cycle_follows(ForgeKind::GitHub);
    }

    #[test]
    fn a_review_outlives_the_folder_of_its_loop_on_gitlab() {
        the_next_cycle_follows(ForgeKind::GitLab);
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
        let ask = ["waiting-add", "--run", &run, "--kind", "question"];
        verb(&[&ask[..], &["--holds", "s1", "--why", WORDS]].concat()).expect("asked");
        let lines = whole.goes();
        assert_eq!(lines[0], "action end operator", "{lines:?}");
        assert!(whole.public().contains("[words withheld "));
        whole
    }

    fn the_operator_reads_the_words(kind: ForgeKind) {
        let mut whole = asked(kind);
        whole.loses_its_folder(false);
        whole.goes();
        let ended = whole.ends();
        assert!(ended[1].ends_with(&format!("\ts1\t{WORDS}")), "{ended:?}");
        let dir = whole.host.looped.dir();
        record_answer(&dir, "q1", "answer q1: yes", None, &Pace::fake(0)).expect("the answer");
        whole.follows();
        verb(&[
            "waiting-settle",
            "--run",
            &whole.host.dir(),
            "--reference",
            "q1",
        ])
        .expect("settled");
        let lines = whole.goes();
        assert_eq!(lines[0], "action end phase-done", "{lines:?}");
        whole.closes();
        assert!(!whole.public().contains("hushed"));
    }

    #[test]
    fn a_question_has_its_words_after_a_new_start_on_github() {
        the_operator_reads_the_words(ForgeKind::GitHub);
    }

    #[test]
    fn a_question_has_its_words_after_a_new_start_on_gitlab() {
        the_operator_reads_the_words(ForgeKind::GitLab);
    }

    /// Nobody is asked what nobody can read: the session takes the question back.
    fn the_session_takes_it_back(kind: ForgeKind) {
        let mut whole = asked(kind);
        let (_, key) = whole.host.run.session();
        whole.loses_its_folder(true);
        let lines = whole.stops_at("action judge q1").join("\n");
        assert!(!lines.contains("[words withheld"), "{lines}");
        assert!(lines.contains("words-lost (withheld: only the machine of the run that asked"));
        assert!(lines.contains(&key), "{key}: {lines}");
        whole.by_the_text(
            "waiting-settle --handle <handle> --reference <q> --withdrawn <why>",
            &[("<q>", "q1"), ("<why>", "gone")],
        );
        let lines = whole.goes();
        assert_eq!(lines[0], "action end phase-done", "{lines:?}");
        whole.closes();
        assert!(!whole.public().contains("hushed"));
    }

    #[test]
    fn a_question_without_words_is_taken_back_on_github() {
        the_session_takes_it_back(ForgeKind::GitHub);
    }

    #[test]
    fn a_question_without_words_is_taken_back_on_gitlab() {
        the_session_takes_it_back(ForgeKind::GitLab);
    }

    /// A loop that an earlier larch began keeps its records where they are. What a done
    /// epic left goes a month later, and that of any other stays.
    #[test]
    fn records_stay_where_they_are_until_the_epic_is_long_done() {
        const DAY: i64 = 24 * 60 * 60;
        let host = Host::new(ForgeKind::GitHub, &[("a", "")]);
        let (dir, place) = (host.looped.dir(), lasting::of(&host.run).expect("a place"));
        lasting::done(&dir, 1_000).expect("done");
        assert_eq!(lasting::sweep(1_000 + 30 * DAY), [""; 0]);
        assert!(place.is_dir());
        // It goes on after all.
        lasting::begin(&dir, "another").expect("begun");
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
}
