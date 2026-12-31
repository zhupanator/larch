//! A whole epic of protocol 3 (#10617) that meets a red default branch, by the calls
//! of the installed brief.
#[cfg(test)]
mod red_epic_tests {
    use super::super::{
        names,
        recovering::recovering_tests::Says,
        whole_epic::whole_epic_tests::{Plot, Whole},
    };
    use crate::{implement_epic_commands::bindings::set_test_var, red_main_commands::TEST_ENTER};
    use larch_core::{
        ENV_CLAUDE_PID,
        implement_epic::forge::ForgeKind,
        red_main::enter::{Entered, Entry},
    };
    use larch_test_support::{FAKE_CHILD_PID, FAKE_DAEMON_PID};
    use std::{cell::RefCell, fs, rc::Rc};

    /// The default branch of every project, and who repairs it.
    #[derive(Default)]
    struct Branch {
        red: bool,
        owner: Option<String>,
        /// Who asked, once each.
        asked: Vec<String>,
    }

    /// Have the forge answer about `branch` as `red-main` reads it there.
    fn answers(branch: &Rc<RefCell<Branch>>) {
        let branch = branch.clone();
        let enter = move |_: &str, token: &str| {
            let mut now = branch.borrow_mut();
            if !now.asked.iter().any(|it| it == token) {
                now.asked.push(token.to_owned());
            }
            let entry = if now.red {
                let owner = now.owner.get_or_insert_with(|| token.to_owned());
                if owner == token {
                    Entry::Mine
                } else {
                    Entry::Claimed
                }
            } else {
                now.owner = None;
                Entry::Green
            };
            Entered {
                entry,
                run: Some(7),
                commit: None,
                claim: None,
                problem: None,
            }
        };
        TEST_ENTER.set(Some(Rc::new(enter)));
    }

    /// Give the calls that follow the variables of a real one: those that the host sets
    /// for a session of process `pid`, and those that the brief writes before it.
    fn called_by(whole: &Whole, pid: i32) {
        const LAUNCHER: &str = "\"${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh\" implement-epic ";
        let pid = pid.to_string();
        set_test_var(ENV_CLAUDE_PID, &pid);
        let text = whole.text();
        let calls = text.lines().filter_map(|it| it.split_once(LAUNCHER));
        let calls = calls.filter(|(_, call)| *call == "session --run <run>");
        let before: Vec<&str> = calls.map(|(before, _)| before).collect();
        assert_eq!(before.len(), 1, "one call of `session`");
        for given in before[0].split_whitespace() {
            let (name, value) = given.split_once('=').expect("a variable");
            set_test_var(name, &value.trim_matches('"').replace("$PPID", &pid));
        }
    }

    fn a_red_branch_is_repaired(kind: ForgeKind) {
        let app = names(kind).app;
        let whole = Whole::new(kind, &[("s1", app, "")], Plot::default());
        let branch = Rc::new(RefCell::new(Branch {
            red: true,
            ..Branch::default()
        }));
        answers(&branch);
        called_by(&whole, FAKE_DAEMON_PID);
        *whole.halts.borrow_mut() = Box::new(|it| it.starts_with("action start "));
        let lines = whole.goes();
        assert_eq!(lines[0], "action start @red-main.1", "{lines:?}");
        let described = format!("red-main {app}");
        assert!(lines.contains(&format!("description {described}")));
        assert!(lines.contains(&"agent-type general-purpose".to_owned()));
        // What its prompt has it follow is installed.
        let prompt = lines.iter().find(|it| it.starts_with("prompt "));
        let steps = format!("{}/skills/shared/red-main.md", whole.host.root);
        assert!(prompt.is_some_and(|it| it.contains(&format!("follow {steps} "))));
        assert!(fs::read_to_string(steps).is_ok());

        // Its project's step waits for it, and no second one starts.
        whole.host.agent("id-red", &described, Says::Working);
        let words = ["--started", "@red-main.1", "--agent", "id-red"];
        assert_eq!(whole.host.after(&words), "wait -");
        assert_eq!(whole.host.next(), "wait -");
        whole.waits.set(whole.waits.get() + 2);
        assert!(!whole.host.run.dir.join("steps/s1").exists());

        branch.borrow_mut().red = false;
        whole.host.agent("id-red", &described, Says::Ended);
        *whole.halts.borrow_mut() = Box::new(|_| false);
        let lines = whole.goes();
        assert_eq!(lines[0], "action end phase-done", "{lines:?}");
        whole.finishes();
        let acts = whole.acts.borrow();
        assert!(!acts.iter().any(|it| it.contains("red-main")), "{acts:?}");
        assert_eq!(branch.borrow().asked.len(), 1);
    }

    #[test]
    fn a_red_branch_is_repaired_first_on_github() {
        a_red_branch_is_repaired(ForgeKind::GitHub);
    }

    #[test]
    fn a_red_branch_is_repaired_first_on_gitlab() {
        a_red_branch_is_repaired(ForgeKind::GitLab);
    }

    /// Another session has the claim: this one goes on, and repairs nothing.
    #[test]
    fn a_branch_that_another_session_repairs_gets_no_second_repair() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let app = names(kind).app;
            let branch = Rc::new(RefCell::new(Branch {
                red: true,
                ..Branch::default()
            }));
            for (pid, starts) in [
                (FAKE_DAEMON_PID, "action start @red-main.1"),
                (FAKE_CHILD_PID, "action start s1.1"),
            ] {
                let whole = Whole::new(kind, &[("s1", app, "")], Plot::default());
                answers(&branch);
                called_by(&whole, pid);
                *whole.halts.borrow_mut() = Box::new(|it| it.starts_with("action start "));
                assert_eq!(whole.goes()[0], starts);
            }
            assert_eq!(branch.borrow().asked.len(), 2);
        }
    }
}
