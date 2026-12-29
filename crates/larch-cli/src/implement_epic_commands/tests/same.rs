//! `checks same` in scratch repositories (#9190). What `git` makes of each
//! merge is recorded in `test_data/git-answers/same.json`.
#[cfg(test)]
mod same_tests {
    use crate::implement_epic_commands::{
        Verb,
        checks::{self, ChecksArgs},
        programs::set_test_programs,
        same::LocalGit,
    };
    use clap::Parser;
    use larch_core::implement_epic::same::SameGit as _;
    use larch_test_support::{
        CLONE_OF_BROKEN_SETTINGS, FakeProcessRunner, ProcessOutputBuilder, RecordedGit, RunFolder,
        git, recorded_merge,
    };
    use std::{fs, path::Path, sync::Arc};

    const GROUP: &str = "same";

    #[derive(Parser)]
    struct ChecksCli {
        #[command(flatten)]
        args: ChecksArgs,
    }

    /// Write `files` (an empty text removes the file), commit them, and give
    /// the new head.
    fn commit(root: &Path, files: &[(&str, &[u8])], message: &str) -> String {
        for (name, text) in files {
            if text.is_empty() {
                fs::remove_file(root.join(name)).expect("remove");
            } else {
                fs::write(root.join(name), text).expect("write");
            }
        }
        git(root, &["add", "-A"]);
        git(root, &["commit", "-q", "-m", message]);
        git(root, &["rev-parse", "HEAD"])
    }

    fn joined(lines: &[String]) -> String {
        let mut text = lines.join("\n");
        text.push('\n');
        text
    }

    fn numbered(count: usize) -> String {
        joined(
            &(1..=count)
                .map(|line| format!("line {line}"))
                .collect::<Vec<_>>(),
        )
    }

    fn with_line(text: &str, at: usize, line: &str) -> String {
        let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
        line.clone_into(&mut lines[at - 1]);
        joined(&lines)
    }

    fn inserted(text: &str, after: usize, line: &str) -> String {
        let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
        lines.insert(after, line.to_owned());
        joined(&lines)
    }

    /// A clone whose `main` has `base`; the PR's branch `pr` changes
    /// `agreed` on it (the agreed head), then `main` changes `target`
    /// (`origin/main`). Returns the dir and the agreed head, the clone on
    /// `pr`.
    fn clone(
        base: &[(&str, &[u8])],
        agreed: &[(&str, &[u8])],
        target: &[(&str, &[u8])],
    ) -> (RunFolder, String) {
        set_test_programs(Arc::new(RecordedGit::new(GROUP)));
        let dir = RunFolder::new();
        let root = dir.path();
        git(root, &["init", "-q", "-b", "main"]);
        commit(root, base, "base");
        git(root, &["checkout", "-q", "-b", "pr"]);
        let before = commit(root, agreed, "the PR");
        git(root, &["checkout", "-q", "main"]);
        let tip = commit(root, target, "the target");
        git(root, &["update-ref", "refs/remotes/origin/main", &tip]);
        git(root, &["checkout", "-q", "pr"]);
        (dir, before)
    }

    /// Merge `origin/main` into `pr`: the new head, or the conflict left.
    fn merge_target(root: &Path) -> Option<String> {
        let line = ["merge", "-q", "--no-ff", "--no-edit", "origin/main"];
        recorded_merge(GROUP, root, &line).then(|| git(root, &["rev-parse", "HEAD"]))
    }

    fn same(root: &Path, before: &str, head: &str) -> Verb {
        let at = root.display().to_string();
        let cli = ChecksCli::try_parse_from([
            "checks",
            "same",
            "--clone",
            &at,
            "--target",
            "origin/main",
            "--before",
            before,
            "--head",
            head,
        ])
        .expect("parses");
        checks::checks(&cli.args)
    }

    /// The verdict word, the owner's clone left as it was.
    fn verdict(root: &Path, before: &str, head: &str) -> String {
        let status = git(root, &["status", "--porcelain"]);
        let at = git(root, &["rev-parse", "HEAD"]);
        let outcome = same(root, before, head).expect("judged");
        assert_eq!(outcome.code, 0);
        assert_eq!(outcome.lines.len(), 1);
        let (word, heads) = outcome.lines[0].split_once(' ').expect("word");
        assert_eq!(heads, format!("{before} {head}"));
        assert_eq!(git(root, &["status", "--porcelain"]), status, "untouched");
        assert_eq!(git(root, &["rev-parse", "HEAD"]), at, "untouched");
        word.to_owned()
    }

    #[test]
    fn a_replay_that_cannot_clone_shows_all_that_git_printed() {
        let (dir, before) = clone(&[("f.txt", b"f\n")], &[("f.txt", b"g\n")], &[("h", b"h\n")]);
        let said = ProcessOutputBuilder::failure(128).stderr(CLONE_OF_BROKEN_SETTINGS);
        let runner = Arc::new(FakeProcessRunner::new([Ok(said.build())]));
        set_test_programs(runner.clone());
        let git = LocalGit::open(dir.path()).expect("open");
        let error = git.replay(&before, &before).expect_err("refused");
        assert!(
            error.starts_with("the replay's clone failed: ")
                && error.contains("bad config line 1")
                && error.ends_with("and the repository exists."),
            "{error}"
        );
        // What tests/recorded_git.rs asks of the installed git.
        let requests = runner.requests();
        let mut asked = requests[0].arguments().to_vec();
        requests[0].program().append_fixed_arguments(&mut asked);
        let from = dir.path().canonicalize().expect("clone");
        let from = from.to_str().expect("path");
        assert_eq!(
            asked,
            ["clone", "--shared", "--no-checkout", from, "replay"]
        );
        assert_eq!(requests.len(), 1);
    }

    #[test]
    fn a_clean_merge_leaving_the_prs_lines_is_the_same() {
        let f = numbered(10);
        let pr = with_line(&f, 5, "five");
        let (dir, before) = clone(
            &[("f.txt", f.as_bytes()), ("g.txt", &b"g\n"[..])],
            &[("f.txt", pr.as_bytes())],
            &[("g.txt", &b"g grew\n"[..])],
        );
        let head = merge_target(dir.path()).expect("clean");
        assert_eq!(verdict(dir.path(), &before, &head), "same");
        // A resolution that changes the PR's lines is not.
        let changed = commit(
            dir.path(),
            &[("f.txt", with_line(&f, 5, "five, but other").as_bytes())],
            "change it",
        );
        assert_eq!(verdict(dir.path(), &before, &changed), "changed");
    }

    #[test]
    fn a_conflict_resolved_with_the_prs_line_at_another_spot_is_changed() {
        let f = numbered(10);
        let (dir, before) = clone(
            &[("f.txt", f.as_bytes())],
            &[("f.txt", inserted(&f, 5, "the PR's line").as_bytes())],
            &[(
                "f.txt",
                with_line(&with_line(&f, 5, "five"), 6, "six").as_bytes(),
            )],
        );
        assert_eq!(merge_target(dir.path()), None, "a conflict");
        let resolved = inserted(
            &with_line(&with_line(&f, 5, "five"), 6, "six"),
            2,
            "the PR's line",
        );
        let head = commit(dir.path(), &[("f.txt", resolved.as_bytes())], "resolved");
        assert_eq!(verdict(dir.path(), &before, &head), "changed");
    }

    #[test]
    fn a_binary_file_the_update_kept_is_the_same() {
        let (dir, before) = clone(
            &[("g.txt", &b"g\n"[..])],
            &[("b.bin", &b"\x00\x01\x02binary\x00"[..])],
            &[("g.txt", &b"g grew\n"[..])],
        );
        let head = merge_target(dir.path()).expect("clean");
        assert_eq!(verdict(dir.path(), &before, &head), "same");
    }

    #[test]
    fn an_edit_the_target_also_made_is_the_same() {
        let f = numbered(10);
        let both = with_line(&f, 3, "three");
        let (dir, before) = clone(
            &[("f.txt", f.as_bytes())],
            &[("f.txt", format!("{both}the PR's last line\n").as_bytes())],
            &[("f.txt", both.as_bytes())],
        );
        let head = merge_target(dir.path()).expect("clean");
        assert_eq!(verdict(dir.path(), &before, &head), "same");
    }

    #[test]
    fn a_renamed_file_the_target_grew_is_the_same() {
        let r = numbered(20);
        let (dir, before) = clone(
            &[("r.txt", r.as_bytes())],
            &[
                ("r.txt", &[]),
                (
                    "s.txt",
                    with_line(&r, 1, "the first line, renamed").as_bytes(),
                ),
            ],
            &[("r.txt", format!("{r}line 21\nline 22\n").as_bytes())],
        );
        let head = merge_target(dir.path()).expect("clean");
        assert!(
            fs::read_to_string(dir.path().join("s.txt"))
                .expect("s.txt")
                .ends_with("line 22\n"),
            "the target's lines followed the rename"
        );
        assert_eq!(verdict(dir.path(), &before, &head), "same");
    }

    #[test]
    fn a_file_name_with_a_tab_is_read() {
        let f = numbered(10);
        let (dir, before) = clone(
            &[("a\tb.txt", f.as_bytes()), ("g.txt", &b"g\n"[..])],
            &[("a\tb.txt", with_line(&f, 5, "five").as_bytes())],
            &[
                ("g.txt", &b"g grew\n"[..]),
                ("a\tb.txt", with_line(&f, 8, "eight").as_bytes()),
            ],
        );
        let head = merge_target(dir.path()).expect("clean");
        assert_eq!(verdict(dir.path(), &before, &head), "same");
        let moved = commit(
            dir.path(),
            &[(
                "a\tb.txt",
                with_line(&with_line(&f, 8, "eight"), 5, "5").as_bytes(),
            )],
            "undo the PR's line",
        );
        assert_eq!(verdict(dir.path(), &before, &moved), "changed");
    }

    #[test]
    fn a_head_or_target_the_clone_has_not_is_refused() {
        let (dir, before) = clone(
            &[("g.txt", &b"g\n"[..])],
            &[("g.txt", &b"g, the PR\n"[..])],
            &[("h.txt", &b"h\n"[..])],
        );
        let missing = "0123456789abcdef0123456789abcdef01234567";
        let refused = same(dir.path(), &before, missing).expect_err("refused");
        assert!(
            refused.starts_with(&format!("--head {missing} is no commit of ")),
            "{refused}"
        );
        let at = dir.path().display().to_string();
        let cli = ChecksCli::try_parse_from([
            "checks",
            "same",
            "--clone",
            &at,
            "--target",
            "origin/gone",
            "--before",
            &before,
            "--head",
            &before,
        ])
        .expect("parses");
        assert!(
            checks::checks(&cli.args)
                .expect_err("refused")
                .starts_with("--target origin/gone is no commit of ")
        );
    }
}
