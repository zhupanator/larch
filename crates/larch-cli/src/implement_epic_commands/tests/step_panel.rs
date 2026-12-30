//! A step's review panel (#9171, #9990): `panel` gives every step Codex and
//! Sonnet, records what it gave and gives that again, and `log` takes no risk
//! under either protocol. On both forges.
#[cfg(test)]
mod step_panel_tests {
    use super::super::{World, names};
    use crate::implement_epic_commands::{LogArgs, PanelArgs, Run, steps};
    use larch_core::implement_epic::{
        forge::ForgeKind,
        table::{StateTable, Step, StepKind},
    };
    use std::fs;

    fn log(run: &Run, step: &str, phase: &str, text: &str) -> Result<(), String> {
        steps::log(&LogArgs {
            run: run.dir.clone(),
            step: step.to_owned(),
            phase: phase.to_owned(),
            text: text.to_owned(),
        })
        .map(|_| ())
    }

    fn panel(run: &Run, step: &str, add: &[&str]) -> Result<Vec<String>, String> {
        steps::panel(&PanelArgs {
            run: run.dir.clone(),
            step: step.to_owned(),
            add: add.iter().map(|name| (*name).to_owned()).collect(),
        })
        .map(|outcome| outcome.lines)
    }

    fn step_log(run: &Run, step: &str) -> String {
        fs::read_to_string(run.dir.join("steps").join(step).join("log.md")).unwrap_or_default()
    }

    /// A protocol-2 world whose table has a step per `(name, note)`.
    fn world(kind: ForgeKind, notes: &[(&str, &str)]) -> World {
        let n = names(kind);
        let world = World::new(kind, n.epic);
        world.run.write("protocol", "2\n").expect("protocol");
        let steps = notes
            .iter()
            .enumerate()
            .map(|(i, (name, note))| {
                let mut step =
                    Step::new(name, StepKind::Issue, Some(&format!("{}#{}", n.app, i + 2)));
                step.note = (*note).to_owned();
                step
            })
            .collect();
        world
            .run
            .save_table(&StateTable::new(steps))
            .expect("table");
        world
    }

    /// Acceptance 1 of #9990: neither a note nor an earlier risk line changes
    /// the panel, and a step's panel stands once it is recorded.
    fn every_step_gets_the_same_panel(kind: ForgeKind) {
        let world = world(kind, &[("s1", ""), ("s2", "risk: risky"), ("s6", "")]);
        let run = &world.run;
        let pair = Ok(vec!["panel codex sonnet".to_owned()]);
        assert_eq!(panel(run, "s1", &[]), pair);
        assert_eq!(panel(run, "s2", &[]), pair);
        let fable = Ok(vec!["panel codex sonnet fable".to_owned()]);
        assert_eq!(panel(run, "s2", &["fable", "fable"]), fable);
        assert_eq!(panel(run, "s2", &[]), fable, "the recorded panel stands");
        assert_eq!(step_log(run, "s2").lines().count(), 2, "each panel once");
        for name in ["gemini", "cursor"] {
            assert_eq!(
                panel(run, "s1", &[name]),
                Err(format!(
                    "unknown reviewer `{name}`: reviewers.tsv lists codex sonnet opus fable"
                ))
            );
        }
        assert_eq!(
            log(run, "s1", "risk", "easy one-line docs change"),
            Err("unknown phase `risk`".to_owned())
        );
        // A log that exists but cannot be read is an error, not "no panel".
        fs::create_dir_all(run.dir.join("steps/s6/log.md")).expect("log dir");
        let error = panel(run, "s6", &[]).expect_err("unreadable log");
        assert!(error.contains("steps/s6/log.md: "), "{error}");
    }

    #[test]
    fn every_step_gets_the_same_panel_on_github() {
        every_step_gets_the_same_panel(ForgeKind::GitHub);
    }

    #[test]
    fn every_step_gets_the_same_panel_on_gitlab() {
        every_step_gets_the_same_panel(ForgeKind::GitLab);
    }
}
