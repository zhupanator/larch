//! Whole epics of protocol 3 that decide what is open by themselves (#10679).
#[cfg(test)]
mod decided_tests {
    use super::super::super::names;
    use super::super::whole_epic_tests::{Plot, Whole};
    use crate::implement_epic_commands::{Run, waitlist::ask_once};
    use larch_core::implement_epic::{deciding, forge::ForgeKind};

    /// More than four questions on one step, the same kind among them: the session decides
    /// each, the step lands, the final review sees that, and the epic closes.
    fn decides_and_closes(kind: ForgeKind) {
        let whole = Whole::new(kind, &[("s1", names(kind).app, "")], Plot::default());
        let run = Run {
            dir: whole.host.run.dir.clone(),
        };
        let ask = move |why: &str| ask_once(&run, &["s1".to_owned()], why).expect("asked");
        ask("Which?");
        // Each comes while the one before is decided.
        let mut more = ["Is it in scope?", "Which?", "How?", "Which?", "Who?"].into_iter();
        *whole.halts.borrow_mut() = Box::new(move |it| {
            if it.starts_with("action judge question:") {
                more.next().map(&ask);
            }
            false
        });
        let lines = whole.goes();
        assert_eq!(lines[0], "action end phase-done", "{lines:?}");
        whole.finishes();
        let table = whole.host.run.table().expect("table");
        assert_eq!(deciding::alone(&table.steps[0]), 6);
        assert!(
            whole
                .acts
                .borrow()
                .iter()
                .filter(|it| it.contains(" question:"))
                .count()
                == 6
        );
    }

    #[test]
    fn an_epic_that_decides_often_closes_on_github() {
        decides_and_closes(ForgeKind::GitHub);
    }

    #[test]
    fn an_epic_that_decides_often_closes_on_gitlab() {
        decides_and_closes(ForgeKind::GitLab);
    }
}
