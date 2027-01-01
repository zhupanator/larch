//! Repairs of private findings whose loop loses its temporary folder (#10719), by the
//! harness of [`super::whole_epic`].
#[cfg(test)]
mod lost_private_tests {
    use super::super::{
        names,
        recovering::recovering_tests::Says,
        session_command::session_command_tests::{Host, verb},
        whole_epic::whole_epic_tests::{Find, Plot, Whole, found},
    };
    use crate::implement_epic_commands::{
        binding::Pace,
        deciding_alone, lasting, own_merge,
        repair_children::{keep_text, nothing_told, of_lost_review},
    };
    use larch_core::implement_epic::{
        forge::{ChangeState, ForgeKind},
        table::{Review, Step, StepState},
        unreviewed,
    };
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

    /// The folder goes once the repair's PR has merged, and before that is recorded.
    fn merges_unrecorded(kind: ForgeKind) -> (Whole, String) {
        let whole = with_a_secret(kind);
        whole.stops_at("after b*:land-1");
        let step = repair(&whole);
        let state = whole.host.run.table().expect("table");
        let state = state.get(&step).expect("the repair").state;
        assert_eq!(state, StepState::Agreed);
        whole.did(&[("land ", 2)]);
        (whole, step)
    }

    /// The next run ends the step by the review that it has: no owner, no landing.
    fn a_merge_is_settled_as_reviewed(kind: ForgeKind) {
        let (mut whole, step) = merges_unrecorded(kind);
        let before = searches(&whole, &step);
        whole.loses_its_folder("second", false);
        whole.stops_at("action end phase-done");
        assert_eq!(searches(&whole, &step), before);
        whole.did(&[("land ", 2)]);
        let dir = whole.host.step_dir(&step);
        for none in ["request-1.json", "attempts"] {
            assert!(!dir.join(none).exists(), "{none}");
        }
        let row = whole.host.run.table().expect("table");
        let row = row.get(&step).expect("the repair");
        assert_eq!((row.state, row.review), (StepState::Done, Review::Agreed));
        whole.closes();
        assert!(!whole.public().contains(SECRET));
    }

    #[test]
    fn a_merge_is_settled_as_reviewed_on_github() {
        a_merge_is_settled_as_reviewed(ForgeKind::GitHub);
    }

    #[test]
    fn a_merge_is_settled_as_reviewed_on_gitlab() {
        a_merge_is_settled_as_reviewed(ForgeKind::GitLab);
    }

    /// A step that was reviewed, and whose agreement wasn't recorded either.
    #[test]
    fn a_merge_ends_a_reviewed_step_from_review() {
        let (mut whole, step) = merges_unrecorded(ForgeKind::GitHub);
        whole.loses_its_folder("second", false);
        whole.host.row(&step, |row| row.state = StepState::Review);
        let run = &whole.host.run;
        assert_eq!(own_merge::settled(run, &step, &Pace::fake(0)), Ok(true));
        let row = run.table().expect("table");
        let row = row.get(&step).expect("the repair");
        assert_eq!((row.state, row.review), (StepState::Merged, Review::Agreed));
        assert_eq!(unreviewed::of(row).count(), 0, "{}", row.note);
    }

    /// An owner at work on the step `a`, whose PR is `state` on the forge.
    fn at_work(kind: ForgeKind, state: StepState, merged: ChangeState) -> (Host, String) {
        let host = Host::new(kind, &[("a", "")]).begun();
        assert_eq!(host.next(), "start a.1");
        host.started("a.1", "id-a", "a own");
        let app = names(kind).app;
        let pr = format!("{app}{}12", names(kind).change);
        let (head, base) = ("a".repeat(40), "e".repeat(40));
        let forge = &host.looped.world.forge;
        forge.add_change(&pr, "a-branch", &head);
        let mut all = forge.state();
        let change = all.changes.get_mut(&pr).expect("the PR");
        change.state = merged;
        change.merge_commit = Some("b".repeat(40));
        change.base_commit = Some(base.clone());
        all.histories
            .insert(format!("{app}:{base}...{head}"), vec![head.clone()]);
        drop(all);
        host.row("a", |row| {
            row.state = state;
            row.mr = vec![pr.clone()];
            row.head = vec![head];
        });
        (host, pr)
    }

    /// `already-done` by the step's own PR is taken once that is merged, and the step is
    /// settled by the merge. Here no review of it is anywhere.
    #[test]
    fn an_own_merge_ends_the_step_from_review_and_agreed() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            for state in [StepState::Review, StepState::Agreed] {
                for merged in [ChangeState::Open, ChangeState::Merged] {
                    let (host, pr) = at_work(kind, state, merged);
                    host.hand_back("a", "already-done", "-", None);
                    let file = host.step_dir("a").join("handback.md");
                    let text = fs::read_to_string(&file).expect("hand-back");
                    let text = text.replace("done_by: x", &format!("done_by: {pr}"));
                    fs::write(&file, text).expect("hand-back");
                    host.after_given("a", &file);
                    host.agent("id-a", "a own", Says::Ended);
                    let taken = verb(&["record", "--run", &host.dir(), "--step", "a"]);
                    let row = || host.run.table().expect("table").steps[0].clone();
                    assert_eq!(row().state, state);
                    if merged == ChangeState::Open {
                        let why = taken.expect_err("not merged");
                        assert!(why.contains("already-done"), "{why}");
                        continue;
                    }
                    assert_eq!(taken.expect("taken").lines, ["next already-done"]);
                    assert_eq!(own_merge::settled(&host.run, "a", &Pace::fake(0)), Ok(true));
                    assert_eq!(row().state, StepState::Done);
                    let unread: Vec<_> = unreviewed::of(&row()).collect();
                    assert_eq!(unread.len(), 1, "{}", row().note);
                }
            }
        }
    }
}
