//! What blocks an epic or a step from outside the epic (#10673), on both fake forges.
#[cfg(test)]
mod outside_blockers_tests {
    use super::super::{
        loop_ledger::loop_ledger_tests::{Loop, value},
        names,
        phases::phases_tests::{larch_runs, looped},
        session_command::session_command_tests::{Host, verb},
        whole_epic::whole_epic_tests::{Plot, Whole},
    };
    use crate::implement_epic_commands::{MoveArgs, steps};
    use larch_core::implement_epic::{
        forge::{FailureKind, ForgeKind},
        table::StepKind,
    };
    use std::{fs, path::Path};

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];

    fn block(looped: &Loop, item: &str, by: &[&str]) {
        let mut state = looped.world.forge.state();
        state.issues.get_mut(item).expect("an item").blocked_by =
            by.iter().map(|it| (*it).to_owned()).collect();
    }

    fn close(looped: &Loop, issue: &str) {
        let mut state = looped.world.forge.state();
        state.issues.get_mut(issue).expect("an issue").open = false;
    }

    /// The epic as a start would change it, and whether there is a loop.
    fn traces(looped: &Loop) -> (String, usize, bool) {
        let state = looped.world.forge.state();
        let epic = state.issues[looped.epic].clone();
        drop(state);
        (epic.body, epic.comments.len(), looped.scratch().exists())
    }

    /// Acceptance 1, 2, 4 and 5.
    #[test]
    fn an_epic_starts_only_once_nothing_outside_it_blocks_it() {
        for kind in KINDS {
            let looped = looped(kind);
            larch_runs(3);
            let n = names(kind);
            let (child, outside) = (format!("{}#2", n.app), format!("{}#90", n.lib));
            let forge = &looped.world.forge;
            forge.add_issue(&outside, "Lay the \"base\"", "");
            block(&looped, n.epic, &[&child, &outside, "z/gone#1"]);
            let before = traces(&looped);

            let why = looped.start_in_scratch().expect_err("blocked");
            let named = format!("by {outside} \"Lay the \"base\"\", an item that this account");
            assert!(why.contains(&named), "{why}");
            assert!(why.contains("once they are closed"), "{why}");
            assert!(!why.contains(&child) && !why.contains("under way"), "{why}");

            block(&looped, n.epic, &[&child, &outside]);
            close(&looped, &outside);
            let kinds = [FailureKind::Timeout, FailureKind::NotFound];
            for refusal in kinds {
                forge.script_refusal("outside_blockers", refusal, "no answer");
                let why = looped.start_in_scratch().expect_err("unread");
                assert!(why.contains("can't read what blocks"), "{why}");
                assert!(why.contains("no answer"), "{why}");
            }
            assert_eq!(traces(&looped), before);

            // Its own open child blocks nothing.
            assert_eq!(value(&looped.start(), "session"), "1");

            // The loop goes on, whatever comes to block the epic meanwhile.
            looped.end();
            forge.add_issue("z/new#1", "New", "");
            block(&looped, n.epic, &["z/new#1"]);
            assert_eq!(value(&looped.start(), "session"), "2");
        }
    }

    /// Acceptance 3 and 5: `s2` waits for an issue of the epic's own project and for
    /// one of another, while `s1` lands. `s3` is moved out of the epic, which each of
    /// its children blocks, and stays open (#10689).
    fn a_step_waits_outside(kind: ForgeKind) {
        let n = names(kind);
        let steps = [("s1", n.app, ""), ("s2", n.app, ""), ("s3", n.app, "")];
        let mut whole = Whole::answered("broken_epic", kind, &steps, Plot::default());
        let (near, far) = (format!("{}#90", n.app), format!("{}#91", n.lib));
        let looped = whole.host.looped.clone();
        looped.world.forge.add_issue(&near, "The near one", "");
        looped.world.forge.add_issue(&far, "The far one", "");
        block(&looped, &format!("{}#3", n.app), &[&near, &far]);
        let [first, second, moved] = [2, 3, 4].map(|number| format!("{}#{number}", n.app));
        block(&looped, n.epic, &[&first, &second, &moved]);
        // GitLab refuses to take the link away.
        let is_refused = kind == ForgeKind::GitLab;
        if is_refused {
            let forge = &looped.world.forge;
            forge.script_refusal("unblock_epic", FailureKind::Denied, "no right to");
        }
        steps::move_out(&MoveArgs {
            run: whole.host.run.dir.clone(),
            step: "s3".to_owned(),
            to: None,
        })
        .expect("moved");

        let lines = whole.goes();
        assert_eq!(lines[0], "action end operator", "{lines:?}");
        let told = format!("step s2 doesn't start before {near},another-project outside the epic");
        assert!(lines[1].contains(&told), "{lines:?}");
        assert!(lines.contains(&"verdict blocked".to_owned()), "{lines:?}");
        let landed = |step: &str| {
            let plot = whole.plot.lock().expect("the plot");
            plot.calls.contains(&format!("land {step}"))
        };
        assert!(landed("s1") && !landed("s2"));
        assert!(!whole.host.run.dir.join("steps/s2").exists());
        // The operator gets all of it, and is told once; the epic's readers don't
        // hear of the other project.
        let file = lines.iter().find_map(|it| it.strip_prefix("hand-back "));
        let file = fs::read_to_string(Path::new(file.expect("a file"))).expect("the hand-back");
        let named = format!("blocked by {near} \"The near one\", {far} \"The far one\"");
        assert!(file.contains(&named), "{file}");
        let left = format!("link-left {moved} may still block {}", n.epic);
        assert_eq!(file.contains(&left), is_refused, "{file}");
        assert_eq!(file.contains("no right to"), is_refused, "{file}");
        assert_eq!(whole.host.run.read("log.md").matches(&told).count(), 1);
        let state = looped.world.forge.state();
        let epic = &state.issues[n.epic];
        let posted = epic.comments.iter().map(|it| it.body.as_str());
        let posted: String = posted.chain([epic.body.as_str()]).collect();
        assert!(posted.contains(&near) && !posted.contains(&far));
        assert!(!posted.contains("The far one"));
        drop(state);

        let ended = whole.ends();
        assert!(ended[0].starts_with("stop\tblocked\t"), "{ended:?}");
        close(&looped, &near);
        close(&looped, &far);
        if is_refused {
            // The operator does what the hand-back says.
            block(&looped, n.epic, &[&first, &second]);
        }
        whole.follows();
        let lines = whole.goes();
        assert_eq!(lines[0], "action end phase-done", "{lines:?}");
        whole.closes();
        assert!(looped.world.forge.state().issues[&moved].open);
    }

    #[test]
    fn a_step_waits_for_what_blocks_it_outside_the_epic_on_github() {
        a_step_waits_outside(ForgeKind::GitHub);
    }

    #[test]
    fn a_step_waits_for_what_blocks_it_outside_the_epic_on_gitlab() {
        a_step_waits_outside(ForgeKind::GitLab);
    }

    /// A person isn't asked for work that something outside the epic blocks.
    #[test]
    fn a_persons_step_waits_outside_too() {
        for kind in KINDS {
            let n = names(kind);
            let host = Host::new(kind, &[("a", "")]).begun();
            host.row("a", |step| step.kind = StepKind::Person);
            let issue = host.run.table().expect("table").steps[0].issue.clone();
            let near = format!("{}#90", n.app);
            let forge = &host.looped.world.forge;
            forge.add_issue(&near, "The near one", "");
            block(&host.looped, &issue.expect("an issue"), &[&near]);
            let lines = || verb(&["next", "--run", &host.dir()]).expect("next").lines;
            let told = lines();
            let outside = format!("outside a {near} blocked by {near} \"The near one\"");
            assert!(told.contains(&outside), "{told:?}");
            assert!(!told.contains(&"person a".to_owned()), "{told:?}");
            close(&host.looped, &near);
            assert!(lines().contains(&"person a".to_owned()));
        }
    }

    /// A session doesn't end over links that can't be read: it waits, and reads them again.
    #[test]
    fn a_session_waits_for_links_that_it_can_not_read() {
        let n = names(ForgeKind::GitHub);
        let whole = Whole::new(ForgeKind::GitHub, &[("s1", n.app, "")], Plot::default());
        *whole.halts.borrow_mut() = Box::new(|it| it.starts_with("action wait"));
        let forge = &whole.host.looped.world.forge;
        forge.script_refusal("outside_blockers", FailureKind::Timeout, "no answer");
        let lines = whole.goes();
        assert_eq!(lines[0], "action wait -", "{lines:?}");
        assert!(lines.iter().any(|it| it.ends_with(" --rest")), "{lines:?}");
        assert_eq!(whole.host.next(), "start s1.1");
    }

    /// Links that can't be read hold their step alone, and only until they can be.
    #[test]
    fn a_step_whose_links_are_unread_waits_alone() {
        let n = names(ForgeKind::GitHub);
        let steps = [("s1", n.app, ""), ("s2", n.app, "")];
        let whole = Whole::new(ForgeKind::GitHub, &steps, Plot::default());
        *whole.halts.borrow_mut() = Box::new(|it| it.starts_with("action start "));
        let forge = &whole.host.looped.world.forge;
        forge.script_refusal("outside_blockers", FailureKind::Timeout, "no answer");
        let lines = whole.goes();
        assert_eq!(lines[0], "action start s2.1", "{lines:?}");
        let next = whole.host.call(&[]);
        assert!(whole.host.run.dir.join("steps/s1").exists(), "{next:?}");
    }
}
