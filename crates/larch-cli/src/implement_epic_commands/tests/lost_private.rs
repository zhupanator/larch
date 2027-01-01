//! Repairs of private findings whose loop loses its temporary folder (#10719), by the
//! harness of [`super::whole_epic`].
#[cfg(test)]
mod lost_private_tests {
    use super::super::{
        names,
        session_command::session_command_tests::Host,
        whole_epic::whole_epic_tests::{Find, Plot, Whole, found},
    };
    use crate::implement_epic_commands::{
        deciding_alone, lasting,
        repair_children::{keep_text, nothing_told, of_lost_review},
    };
    use larch_core::implement_epic::{forge::ForgeKind, table::Step};
    use std::{fs, path::Path};

    const SECRET: &str = "The password is printed";
    /// The file of the finding, for the owner of its repair.
    const FILE: &str = "private-C1-R1-F1.md";

    /// One child, and a finding in it that only the owner of its repair may read.
    fn with_a_secret(kind: ForgeKind) -> Whole {
        let secret = Find {
            private: true,
            ..found("1-1", SECRET, "lib/s1.ex:2")
        };
        let plot = Plot {
            finds: vec![secret],
            ..Plot::default()
        };
        Whole::answered("lost_private", kind, &[("s1", names(kind).app, "")], plot)
    }

    /// The step of the repair.
    fn repair(whole: &Whole) -> String {
        let table = whole.host.run.table().expect("table");
        let mut steps = table.steps.iter().map(|it| it.name.clone());
        steps.find(|it| it != "s1").expect("the repair")
    }

    /// How often a reviewer searched the PR of `step`.
    fn searches(whole: &Whole, step: &str) -> usize {
        let calls = &whole.plot.lock().expect("the plot").calls;
        let of = format!("search {step} ");
        calls.iter().filter(|it| it.starts_with(&of)).count()
    }

    /// The folder goes before the repair's owner starts, and again before its landing. The
    /// second run's owner gets the text, and the third has the review of its PR.
    fn what_is_private_outlives_the_folder(kind: ForgeKind) {
        let mut whole = with_a_secret(kind);
        whole.stops_at("action start b*.1");
        let step = repair(&whole);
        let place = lasting::of(&whole.host.run).expect("a place");
        let kept = place.join("steps").join(&step).join(FILE);
        assert!(fs::read_to_string(kept).expect("kept").contains(SECRET));

        whole.loses_its_folder("second", false);
        whole.stops_at("b*:land-1");
        let own = whole.host.step_dir(&step).join(FILE);
        let text = fs::read_to_string(&own).expect("the owner has the text");
        assert!(text.contains(SECRET));
        let before = searches(&whole, &step);
        assert!(before > 0);

        whole.loses_its_folder("third", false);
        whole.stops_at("action end phase-done");
        assert_eq!(searches(&whole, &step), before);
        whole.did(&[("land ", 2)]);
        whole.closes();
        assert!(!whole.public().contains(SECRET));
    }

    #[test]
    fn what_is_private_outlives_the_folder_on_github() {
        what_is_private_outlives_the_folder(ForgeKind::GitHub);
    }

    #[test]
    fn what_is_private_outlives_the_folder_on_gitlab() {
        what_is_private_outlives_the_folder(ForgeKind::GitLab);
    }

    /// The rest of a repair has a step of its own, which names no finding. Its owner gets the
    /// text too, and isn't started where it is gone.
    #[test]
    fn the_rest_of_a_repair_gets_the_text() {
        let whole = with_a_secret(ForgeKind::GitHub);
        whole.stops_at("action start b*.1");
        let run = &whole.host.run;
        let mut table = run.table().expect("table");
        let first = table.get(&repair(&whole)).expect("the repair").clone();
        let rest = Step {
            name: "rest".to_owned(),
            note: String::new(),
            ..first.clone()
        };
        table.steps.push(rest.clone());
        run.save_table(&table).expect("table");
        assert_eq!(nothing_told(run, &rest), Ok(None));
        let own = whole.host.step_dir("rest").join(FILE);
        assert!(fs::read_to_string(&own).expect("the text").contains(SECRET));
        let kept = lasting::of(run).expect("a place").join("steps");
        fs::remove_dir_all(kept).expect("what the steps kept");
        for file in [own, whole.host.step_dir(&first.name).join(FILE)] {
            fs::remove_file(file).expect("the text");
        }
        let why = nothing_told(run, &rest).expect("told").expect("it is gone");
        assert!(why.contains("C1-R1-F1 stays open"), "{why}");
    }

    /// Nobody has the text any more: no owner starts, and the finding stays open by name.
    fn a_text_that_is_gone(kind: ForgeKind) {
        let mut whole = with_a_secret(kind);
        whole.stops_at("action start b*.1");
        let step = repair(&whole);
        let place = lasting::of(&whole.host.run).expect("a place");
        fs::remove_dir_all(place.join("steps")).expect("what the steps kept");
        whole.loses_its_folder("second", false);
        whole.goes();
        let given_up = deciding_alone::given_up(&whole.host.run).expect("the rows");
        assert!(
            matches!(&given_up[..], [(of, why)] if *of == step && why.contains("C1-R1-F1 stays open")),
            "{given_up:?}"
        );
        assert!(!Path::new(&whole.host.step_dir(&step).join("request-1.json")).exists());
    }

    #[test]
    fn a_text_that_is_gone_starts_no_owner_on_github() {
        a_text_that_is_gone(ForgeKind::GitHub);
    }

    #[test]
    fn a_text_that_is_gone_starts_no_owner_on_gitlab() {
        a_text_that_is_gone(ForgeKind::GitLab);
    }

    /// A review that begins anew names its findings as the lost one did. Both texts stay.
    #[test]
    fn the_next_review_keeps_the_texts_of_the_lost_one() {
        let host = Host::new(ForgeKind::GitHub, &[("a", "")]);
        let run = &host.run;
        let keep = |text: &str| keep_text(run, "a", &(FILE.to_owned(), text.to_owned()));
        let (kept, is_new) = keep("first").expect("kept");
        assert!(is_new);
        assert!(!keep("again").expect("kept").1);
        for _ in 0..2 {
            of_lost_review(run, 1).expect("named");
        }
        assert!(keep("second").expect("kept").1);
        let own = host.step_dir("a").join(FILE);
        for file in [&kept, &own] {
            assert_eq!(fs::read_to_string(file).expect("the new one"), "second");
            let old = file.with_file_name("private-review-1-C1-R1-F1.md");
            assert_eq!(fs::read_to_string(old).expect("the old one"), "first");
        }
        assert_ne!(kept, own);
    }
}
