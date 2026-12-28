//! #10050, acceptance 3: what `wait` answers of a job that succeeded, failed,
//! was stopped, still runs, lost its process or has a damaged result file.
#[cfg(test)]
mod job_answer_tests {
    use super::super::{World, left_jobs::left_jobs_tests::leave, names};
    use crate::implement_epic_commands::{
        ImplementEpicCommand, Outcome, bindings::bgjob_registry_root, dispatch,
    };
    use clap::Parser;
    use larch_core::implement_epic::{
        forge::ForgeKind,
        table::{StateTable, Step, StepKind},
    };
    use std::{collections::BTreeSet, fs, path::PathBuf};

    #[derive(Parser)]
    struct Line {
        #[command(subcommand)]
        verb: ImplementEpicCommand,
    }

    fn world() -> (World, PathBuf) {
        let n = names(ForgeKind::GitHub);
        let world = World::new(ForgeKind::GitHub, n.epic);
        world.keep_installation();
        world.run.write("protocol", "2\n").expect("protocol");
        let step = Step::new("s1", StepKind::Issue, Some(&format!("{}#5", n.app)));
        world
            .run
            .save_table(&StateTable::new(vec![step]))
            .expect("table");
        let dir = world.run.step_dir("s1").expect("step dir");
        fs::create_dir_all(dir.join("bgjob")).expect("bgjob");
        (world, dir)
    }

    /// `wait` for `job`, its context line, which the first wait has, left out.
    fn wait(world: &World, job: &str) -> Outcome {
        let run = world.run.dir.display().to_string();
        let words = [
            "implement-epic",
            "wait",
            "--run",
            &run,
            "--step",
            "s1",
            "--job",
            job,
        ];
        let line = Line::try_parse_from(words).expect("wait");
        let mut outcome = dispatch(line.verb).expect("wait");
        assert!(
            outcome.lines[0].starts_with("context "),
            "{:?}",
            outcome.lines
        );
        outcome.lines.remove(0);
        outcome
    }

    #[test]
    fn each_end_of_a_job_has_its_own_answer() {
        let (world, dir) = world();
        let logs = dir.join("bgjob");
        let ended = |job: &str, rc: &str| {
            let text = format!("BGJOB_RC={rc}\nBGJOB_ELAPSED_S=7\nSTEP={job}\n");
            fs::write(logs.join(format!("{job}.result.env")), text).expect("result");
            fs::write(logs.join(format!("{job}.stdout.log")), "green\nlast\n").expect("out");
            fs::write(logs.join(format!("{job}.stderr.log")), "why\n").expect("err");
        };
        for (job, rc) in [
            ("good", "0"),
            ("bad", "1"),
            ("late", "timeout"),
            ("cut", "stopped"),
            ("orphan", "orphaned"),
        ] {
            ended(job, rc);
        }
        ended("other", "0");
        fs::write(
            logs.join("other.result.env"),
            "BGJOB_RC=0\nBGJOB_ELAPSED_S=7\nSTEP=good\n",
        )
        .expect("another job's result");
        fs::write(logs.join("torn.result.env"), "BGJOB_R").expect("damaged");
        let _left = leave(&dir, &bgjob_registry_root(), "ci");

        let good = wait(&world, "good");
        let errors = format!("stderr {}", logs.join("good.stderr.log").display());
        assert_eq!(
            good.lines,
            ["done good rc 0 7 s", "green", "last", errors.as_str()]
        );
        assert_eq!(good.code, 0);
        let bad = wait(&world, "bad");
        let errors = format!("stderr {}", logs.join("bad.stderr.log").display());
        assert_eq!(
            bad.lines,
            [
                "failed bad rc 1 7 s",
                "green",
                "last",
                errors.as_str(),
                "why"
            ]
        );
        let first = |job: &str| {
            let outcome = wait(&world, job);
            (outcome.lines[0].clone(), outcome.code)
        };
        assert_eq!(first("late"), ("failed late rc timeout 7 s".to_owned(), 2));
        assert_eq!(first("cut"), ("stopped cut rc stopped 7 s".to_owned(), 4));
        assert_eq!(
            first("orphan"),
            ("lost orphan rc orphaned 7 s".to_owned(), 5)
        );
        assert_eq!(first("gone"), ("lost gone".to_owned(), 5));
        let running = first("ci");
        assert!(running.0.starts_with("running ci "), "{running:?}");
        for job in ["torn", "other"] {
            let (line, code) = first(job);
            assert!(line.starts_with(&format!("unreadable {job}")), "{line}");
            assert_eq!(code, 6);
        }
        let codes: BTreeSet<u8> = [good.code, bad.code, running.1, 4, 5, 6].into();
        assert_eq!(codes.len(), 6, "each state has its own exit code");
    }

    /// A long log is cut at whole lines from its end, and says so.
    #[test]
    fn a_long_log_is_given_from_its_end() {
        let (world, dir) = world();
        let logs = dir.join("bgjob");
        fs::write(
            logs.join("long.result.env"),
            "BGJOB_RC=0\nBGJOB_ELAPSED_S=7\nSTEP=long\n",
        )
        .expect("result");
        let text: String = (0..2_000)
            .flat_map(|n| ["line ".to_owned(), n.to_string(), "\n".to_owned()])
            .collect();
        fs::write(logs.join("long.stdout.log"), text).expect("log");
        let lines = wait(&world, "long").lines;
        let kept = lines.len() - 2;
        assert_eq!(
            lines[1],
            format!(
                "({} earlier lines in {})",
                2_000 - kept,
                logs.join("long.stdout.log").display()
            )
        );
        assert_eq!(lines[2], format!("line {}", 2_000 - kept));
        assert_eq!(lines.last().map(String::as_str), Some("line 1999"));
    }
}
