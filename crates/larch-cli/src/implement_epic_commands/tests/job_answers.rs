//! #10050, acceptance 3: what `wait` answers of a job that succeeded, failed,
//! was stopped, still runs, lost its process or has a damaged result file.
#[cfg(test)]
mod job_answer_tests {
    use super::super::{World, left_jobs::left_jobs_tests::runs_on, names};
    use crate::implement_epic_commands::{
        ImplementEpicCommand, Outcome, bindings::bgjob_registry_root, dispatch,
    };
    use clap::Parser;
    use larch_core::{
        ProcessIdentityHost as _,
        implement_epic::{
            forge::ForgeKind,
            table::{StateTable, Step, StepKind},
        },
    };
    use std::{collections::BTreeSet, fs, path::PathBuf, time::Duration};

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
        let host = runs_on(&dir, &bgjob_registry_root(), "ci");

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
        // It waits its whole limit out, by the host's clock.
        assert_eq!(host.monotonic_now(), Duration::ZERO);
        let running = first("ci");
        assert_eq!(running.0, "running ci 150 s");
        assert_eq!(host.monotonic_now(), Duration::from_secs(150));
        for job in ["torn", "other"] {
            let (line, code) = first(job);
            assert!(line.starts_with(&format!("unreadable {job}")), "{line}");
            assert_eq!(code, 6);
        }
        let codes: BTreeSet<u8> = [good.code, bad.code, running.1, 4, 5, 6].into();
        assert_eq!(codes.len(), 6, "each state has its own exit code");
    }

    /// `job` ended well with `text` as its output: its answer, and the count
    /// in the header that says what was left out.
    fn ended_with(job: &str, text: &str) -> (Vec<String>, Option<usize>) {
        let (world, dir) = world();
        let logs = dir.join("bgjob");
        fs::write(
            logs.join(format!("{job}.result.env")),
            format!("BGJOB_RC=0\nBGJOB_ELAPSED_S=7\nSTEP={job}\n"),
        )
        .expect("result");
        let log = logs.join(format!("{job}.stdout.log"));
        fs::write(&log, text).expect("log");
        let lines = wait(&world, job).lines;
        let left = lines[1]
            .strip_prefix('(')
            .and_then(|line| line.strip_suffix(&format!(" earlier lines in {})", log.display())))
            .map(|count| count.parse().expect("a count"));
        (lines, left)
    }

    /// A review's findings: `count` of them, 1,000 characters each, with its
    /// last line.
    fn review(count: usize) -> String {
        let text = "é".repeat(986);
        (1..=count)
            .map(|n| format!("## {n:04}: {text}\n"))
            .chain(["answered 1 ran codex failed -\n".to_owned()])
            .collect()
    }

    /// A larch job's output is its answer: whole while the Bash tool shows it.
    #[test]
    fn a_long_review_is_given_whole_up_to_what_the_tool_shows() {
        let text = review(25);
        let (lines, left) = ended_with("review-1", &text);
        assert_eq!(left, None);
        assert_eq!(lines[1..].join("\n") + "\n", text);

        let (lines, left) = ended_with("review-1", &review(60));
        let left = left.expect("a header");
        let size: usize = lines.iter().map(|line| line.chars().count() + 1).sum();
        assert!((27_000..29_000).contains(&size), "{size}");
        assert_eq!(lines.len(), 2 + 61 - left);
        assert!(lines[2].starts_with(&format!("## {:04}: ", left + 1)));
        assert_eq!(
            lines.last().map(String::as_str),
            Some("answered 1 ran codex failed -")
        );
    }

    /// A line past its limit is left out too, and the header alone names the
    /// log, for a larch job's output, a check's and any job's stderr.
    #[test]
    fn a_line_over_a_limit_leaves_the_header_alone() {
        let (world, dir) = world();
        let logs = dir.join("bgjob");
        let text = "x".repeat(30_000);
        for (job, end) in [
            ("review-1", "stdout"),
            ("check-1", "stdout"),
            ("green-1", "stderr"),
        ] {
            fs::write(
                logs.join(format!("{job}.result.env")),
                format!("BGJOB_RC=1\nBGJOB_ELAPSED_S=7\nSTEP={job}\n"),
            )
            .expect("result");
            let log = logs.join(format!("{job}.{end}.log"));
            fs::write(&log, format!("{text}\n")).expect("log");
            let mut said = vec![format!("failed {job} rc 1 7 s")];
            if end == "stderr" {
                said.push(format!("stderr {}", log.display()));
            }
            said.push(format!("(1 earlier lines in {})", log.display()));
            assert_eq!(wait(&world, job).lines, said);
        }
        // One that just fits is given.
        let (lines, left) = ended_with("check-1", &"x".repeat(7_999));
        assert_eq!((lines[1].len(), left), (7_999, None));
    }

    /// A check's log is cut at whole lines from its end, and says so.
    #[test]
    fn a_long_check_is_given_from_its_end() {
        let text: String = (0..2_000)
            .flat_map(|n| ["line ".to_owned(), n.to_string(), "\n".to_owned()])
            .collect();
        let (lines, left) = ended_with("check-3", &text);
        let kept = lines.len() - 2;
        assert_eq!(left, Some(2_000 - kept));
        let size: usize = lines[2..].iter().map(|line| line.len() + 1).sum();
        assert!((7_900..=8_000).contains(&size), "{size}");
        assert_eq!(lines[2], format!("line {}", 2_000 - kept));
        assert_eq!(lines.last().map(String::as_str), Some("line 1999"));
    }
}
