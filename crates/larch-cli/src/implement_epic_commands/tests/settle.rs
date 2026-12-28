//! `settle` (#9185) on a step directory: it reads the round's files in one
//! scan, prints the tally, and refuses with every fault and nothing on
//! stdout.
#[cfg(test)]
mod settle_tests {
    use crate::implement_epic_commands::{ImplementEpicCommand, SettleArgs, round_names, steps};
    use larch_core::implement_epic::forge::ForgeKind;
    use std::{fs, path::Path};

    fn settle(dir: &Path, round: u32) -> Result<Vec<String>, String> {
        steps::settle(&SettleArgs {
            dir: dir.to_path_buf(),
            round,
        })
        .map(|outcome| outcome.lines)
    }

    /// What the command line prints of `settle`, with the rounds in it named.
    fn printed(dir: &Path, round: u32) -> Vec<String> {
        let args = || SettleArgs {
            dir: dir.to_path_buf(),
            round,
        };
        let step = round_names::step_of(&ImplementEpicCommand::Settle(args()));
        assert!(step.is_some());
        round_names::in_result(step, steps::settle(&args()))
            .expect("settled")
            .lines
    }

    fn write(dir: &Path, name: &str, text: &str) {
        fs::write(dir.join(name), text).expect("write");
    }

    fn step_dir() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("dir");
        write(
            dir.path(),
            "triage-1.md",
            "heads: abc\nreviewers: codex\n## 1. accepted: one\nraised: codex-1\nseverity: not blocking\nfix 1a (codex-1): a\n## 2. contested: two\nraised: codex-2\nseverity: blocking\nfix 2a (codex-2): b\nwhy: line 3 shows it\n",
        );
        write(
            dir.path(),
            "findings-1-codex.md",
            "## 1. not blocking: x\n## 2. blocking: y\n",
        );
        write(dir.path(), "log.md", "not read\n");
        fs::create_dir(dir.path().join("clones")).expect("clones");
        dir
    }

    #[test]
    fn settle_prints_each_item_and_what_is_due() {
        let dir = step_dir();
        assert_eq!(
            settle(dir.path(), 1).expect("settled"),
            [
                "item\t1\tfix\t1a\tnot blocking\taccepted",
                "item\t2\topen\t-\t-\topen",
                "settled accepted 1 agreed 0 majority 0 tie 0 dropped 0 open 1",
                "due discuss 1",
            ]
        );
        write(
            dir.path(),
            "vote-1-1-owner.md",
            "## 2. keep\nseverity: blocking\n",
        );
        write(
            dir.path(),
            "vote-1-1-codex.md",
            "heads: abc\n## 2. amend new: shorter\nseverity: blocking\nfix: one line\n",
        );
        let lines = settle(dir.path(), 1).expect("settled");
        assert_eq!(
            lines[1],
            "item\t2\tfix\t2.1.codex\tblocking\tagreed in round 1"
        );
        assert_eq!(lines.last().map(String::as_str), Some("due compile"));
    }

    /// `settle` logs its own `settled` line, a repeated call only once, and
    /// `check-worker` takes the wording it prints (#10026).
    #[test]
    fn settle_logs_its_line_and_its_wording_passes_check_worker() {
        let world = super::super::World::new(ForgeKind::GitHub, "a/app#1");
        world.run.write("protocol", "2\n").expect("protocol");
        let dir = world.run.step_dir("s1").expect("step");
        for file in ["triage-1.md", "findings-1-codex.md"] {
            fs::copy(step_dir().path().join(file), dir.join(file)).expect("copy");
        }
        write(
            &dir,
            "vote-1-1-owner.md",
            "## 2. keep\nseverity: blocking\n",
        );
        write(
            &dir,
            "vote-1-1-codex.md",
            "heads: abc\n## 2. keep\nseverity: blocking\n",
        );
        settle(&dir, 1).expect("settled");
        let lines = printed(&dir, 1);
        let log = fs::read_to_string(dir.join("log.md")).expect("log");
        let settled = " settled: settled accepted 1 agreed 1 majority 0 tie 0 dropped 0 open 0\n";
        assert_eq!(log.matches(settled).count(), 1, "{log}");

        let how = lines[1].rsplit('\t').next().expect("how");
        assert_eq!(how, "agreed in round 1");
        // The second is how version 61.1.1 printed it.
        for how in [how, "agreed 1"] {
            write(
                &dir,
                "findings-1.md",
                &format!(
                    "heads: abc\n## 1. not blocking: one\nFix 1a: a\nsettled: accepted\n## 2. blocking: two\nFix 2a: b\nsettled: {how}\n"
                ),
            );
            assert_eq!(
                super::super::compiled::compiled_tests::compiled(&dir, 1),
                Ok(vec!["findings-1.md: 1 blocking, 1 not blocking".to_owned()]),
                "{how}"
            );
        }
    }

    #[test]
    fn settle_refuses_with_every_fault() {
        let dir = step_dir();
        write(dir.path(), "vote-1-1-owner.md", "none:\n");
        let refusal = settle(dir.path(), 1).expect_err("refused");
        assert!(
            refusal.contains("the owner makes no call that can fail"),
            "{refusal}"
        );
        assert!(
            refusal.contains("; vote-1-1-owner.md's `none:` gives no reason"),
            "{refusal}"
        );
        assert!(
            settle(dir.path(), 2)
                .expect_err("no triage")
                .contains("no triage-2.md")
        );
        assert!(settle(&dir.path().join("missing"), 1).is_err());
    }
}
