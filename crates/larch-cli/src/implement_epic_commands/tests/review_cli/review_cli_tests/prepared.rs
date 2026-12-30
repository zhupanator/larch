//! Reviews given as values in place of calls (#10056), and the test that holds
//! them to what the calls leave.

use super::{
    super::super::prepared_round::{PreparedCall, PreparedRound},
    SONNET_SESSION, Setup, THREAD,
};
use crate::implement_epic_commands::{review_cli::context::of_round, tests::block_on};
use larch_core::{implement_epic::panel_pins::Cli, reviewer_panel::PanelUsage};

impl Setup {
    /// Review 1 of both PRs by the fake Codex and Sonnet, each with the
    /// findings given, as its file has them; one that is given none lost its
    /// answer.
    pub(super) fn prepared(&self, codex: Option<&str>, sonnet: Option<&str>) -> PreparedRound {
        let panel = [Cli::Codex, Cli::Sonnet];
        let mut round = PreparedRound::review(&self.world.forge, ("s1", 1), &panel, &self.prs);
        let heads = round.inputs.heads().join(",");
        let answer =
            |findings: Option<&str>| findings.map(|findings| format!("heads: {heads}\n{findings}"));
        let mut other = PreparedCall::new(Cli::Sonnet, SONNET_SESSION, answer(sonnet));
        // What the fake Claude says it used.
        other.usage = PanelUsage {
            input: 5,
            output: 2,
            ..PanelUsage::default()
        };
        round.calls = vec![PreparedCall::new(Cli::Codex, THREAD, answer(codex)), other];
        round
    }

    /// Codex's clean review 1, as its call leaves it, with `--post` when
    /// `posted`.
    pub(super) fn prepare_codex(&self, posted: bool) {
        let mut round = self.prepared(Some("result: none\n"), None);
        round.calls.truncate(1);
        self.prepare(&round, posted);
    }

    /// Write `round` as calls leave it, with `--post` for the first PR when
    /// `posted`.
    pub(super) fn prepare(&self, round: &PreparedRound, posted: bool) {
        round.write(&self.dir(), &self.world.forge, &self.prs[0], posted);
        let forge = self.world.dyn_forge();
        let table = self.run.table().expect("table");
        let issue = table.steps[0].issue.as_deref().expect("an issue");
        let issue = block_on(forge.read_issue(issue)).expect("issue");
        block_on(of_round(forge, &self.run, ("s1", 1), (&issue, &[]))).expect("context");
    }
}

#[cfg(test)]
mod prepared_tests {
    use super::super::{ReviewCliArgs, SONNET_SESSION, Setup, last, listed, setup};
    use larch_core::implement_epic::forge::ForgeKind;
    use std::{collections::BTreeMap, fs, path::Path};

    /// Every file under `dir` but the clones', by its path there, and the log
    /// without its times.
    fn files_under(dir: &Path) -> BTreeMap<String, String> {
        let mut files = BTreeMap::new();
        let mut names = listed(dir);
        names.retain(|name| name != "clones");
        while let Some(name) = names.pop() {
            let path = dir.join(&name);
            if path.is_dir() {
                files.insert(format!("{name}/"), String::new());
                names.extend(listed(&path).iter().map(|inner| format!("{name}/{inner}")));
            } else {
                let text = fs::read_to_string(&path).expect("text");
                files.insert(name, text);
            }
        }
        let log = files.get_mut("log.md").expect("a log");
        let untimed = log.lines().map(|line| {
            let (_, said) = line.split_once("Z ").expect("a time");
            format!("{said}\n")
        });
        *log = untimed.collect();
        files
    }

    /// A prepared review is what its calls leave: the same files of the step, to
    /// the byte, and the same comments on the PRs. In the last case Codex alone
    /// was called, and its answer is lost with its post.
    #[test]
    fn a_prepared_review_is_what_its_calls_leave() {
        const FILE: &str = "findings-1-codex.md";
        const FOUND: &str = "## 1. wrong\nsrc/a.rs:1\n";
        for (kind, posted, clis) in [
            (ForgeKind::GitHub, true, &["codex", "sonnet"][..]),
            (ForgeKind::GitLab, false, &["codex", "sonnet"]),
            (ForgeKind::GitHub, true, &["codex"]),
        ] {
            let called = setup(kind);
            let clone = called.clone();
            let text = format!("{}\n{FOUND}findings: 1", called.heads_line());
            called.answer(&text);
            called.fake_claude(SONNET_SESSION, &text);
            for cli in clis {
                let mut args = ReviewCliArgs {
                    cli: Some((*cli).to_owned()),
                    ..called.args(&clone, "review", "1")
                };
                args.post = posted.then(|| called.prs[0].clone());
                let outcome = called.outcome(&args);
                assert_eq!(outcome.code, 0, "{:?}", outcome.lines);
                assert_eq!(last(&outcome), format!("wrote findings-1-{cli}.md"));
            }
            let lost = clis.len() == 1;
            if lost {
                for name in [FILE, ".findings-1-codex.md.writer"] {
                    fs::remove_file(called.dir().join(name)).expect("removed");
                }
                called.drop_comment(&called.prs[0], FILE);
                fs::remove_dir_all(called.dir().join("posting").join(FILE)).expect("no record");
            }
            let left = files_under(&called.dir());

            let given = setup(kind);
            let found = FOUND.replace("wrong", "blocking: wrong");
            let found = (!lost).then_some(found.as_str());
            let mut round = given.prepared(found, found);
            round.calls.truncate(clis.len());
            let rows = left["cli-usage.tsv"].lines().skip(1);
            for (call, row) in round.calls.iter_mut().zip(rows) {
                let row: Vec<&str> = row.split('\t').collect();
                let seconds = row[11].parse().expect("seconds");
                call.time = (seconds, row[12].to_owned(), row[13].to_owned());
            }
            given.prepare(&round, posted);
            let prepared = files_under(&given.dir());
            for (name, text) in &left {
                assert_eq!(prepared.get(name), Some(text), "{name}");
            }
            assert_eq!(prepared.len(), left.len(), "{:?}", prepared.keys());
            let comments = |setup: &Setup| {
                let state = setup.world.forge.state();
                let of_pr = |pr: &String| state.changes[pr].comments.clone();
                setup.prs.each_ref().map(of_pr)
            };
            assert_eq!(comments(&given), comments(&called));
        }
    }
}
