//! The programs that the scripted owner's verbs start, answered in the test's
//! process (#10145): the reviewer CLIs, and larch's git on the real folders by
//! the in-process git. A git command that isn't answered here fails the test.

use super::{
    super::super::review_cli::review_cli_tests::programs::{Called, Programs, Reply},
    THREAD,
    first_job::copy,
};
use larch_test_support::git_try;
use std::{fs, io::Write as _, path::Path, sync::Arc};

pub(super) fn programs(real: bool) -> Arc<Programs> {
    let programs = Programs::default();
    if real {
        programs.with_git();
        programs.with_vendors();
    } else {
        programs.answer_git(git);
    }
    Arc::new(programs)
}

fn git(directory: &Path, subcommand: &str, arguments: &[String]) -> Reply {
    let mut words = vec![subcommand];
    words.extend(arguments.iter().map(String::as_str));
    let quietly = match words[..] {
        // What a sibling lends saves only time.
        ["clone", "--reference-if-able", _, "--dissociate", url, name] | ["clone", url, name] => {
            vec!["clone", "-q", url, name]
        }
        ["checkout", "--detach", commit] => vec!["checkout", "-q", "--detach", commit],
        ["checkout", "-B", branch, start] => vec!["checkout", "-q", "-B", branch, start],
        ["branch", "--set-upstream-to", upstream, branch] => {
            vec!["branch", "--set-upstream-to", upstream, branch]
        }
        ["diff", "--no-ext-diff", "--name-only"] => return unsaved(directory),
        ["diff", "--no-ext-diff", from, to] => return Reply::says(diff(directory, from, to)),
        _ => panic!("no answer to git {words:?}"),
    };
    match git_try(directory, &quietly) {
        Ok(_) => Reply::says(""),
        Err(why) => Reply::exits(128, &format!("fatal: {why}")),
    }
}

/// The tracked files that differ from the index: none, or the test fails.
fn unsaved(directory: &Path) -> Reply {
    let status = git_try(directory, &["status", "--porcelain"]).expect("status");
    let tracked = status.lines().find(|line| !line.starts_with("?? "));
    assert_eq!(tracked, None, "no answer to a changed clone");
    Reply::says("")
}

/// The trees of the served `main`, of the step's first commit and of its fix.
const MAIN: &str = "3e21a205dd9b55021aeae87965092623807e455f";
const MADE: &str = "0002d5f4de071197d8b95ede8a24c4fc8fbec8be";
const FIXED: &str = "fcca823d00b1842be054c6963c93d91ac3d897ab";

/// What git 2.56 said of the files of [`super::checked`], which come first in a
/// change from [`MAIN`].
const CHECKS: &str = r"diff --git a/Makefile b/Makefile
new file mode 100644
index 0000000..05d52d8
--- /dev/null
+++ b/Makefile
@@ -0,0 +1,2 @@
+rust-check:
+	@sh rust-check.sh
diff --git a/lint.sh b/lint.sh
new file mode 100644
index 0000000..43820a6
--- /dev/null
+++ b/lint.sh
@@ -0,0 +1 @@
+test -s x.txt
diff --git a/rust-check.sh b/rust-check.sh
new file mode 100644
index 0000000..22d7667
--- /dev/null
+++ b/rust-check.sh
@@ -0,0 +1,11 @@
+echo RUST_CLIPPY_CHANGED_PATHS=x.rs
+echo RUST_CLIPPY_SELECTED_PACKAGES=x
+echo RUST_CLIPPY_SELECTED_TARGETS=
+echo RUST_CLIPPY_COMMAND=cargo clippy --locked
+if grep -q '^X' x.txt; then
+echo '    Finished `dev` profile [unoptimized] target(s) in 0.1s' >&2
+echo RUST_CLIPPY_HOOK_RAN=true
+else
+echo 'error: x.txt has no X' >&2
+exit 101
+fi
";

/// What git 2.56 said of `x.txt` in each change that a review of the step is
/// given. No test reads the text: those of what is staged are `review_cli`'s.
const DIFFS: [(&str, &str, &str); 3] = [
    (
        MAIN,
        MADE,
        "diff --git a/x.txt b/x.txt\nnew file mode 100644\nindex 0000000..62d8fe9\n--- /dev/null\n+++ b/x.txt\n@@ -0,0 +1 @@\n+X\n",
    ),
    (
        MAIN,
        FIXED,
        "diff --git a/x.txt b/x.txt\nnew file mode 100644\nindex 0000000..188b8f0\n--- /dev/null\n+++ b/x.txt\n@@ -0,0 +1,2 @@\n+X\n+last\n",
    ),
    (
        MADE,
        FIXED,
        "diff --git a/x.txt b/x.txt\nindex 62d8fe9..188b8f0 100644\n--- a/x.txt\n+++ b/x.txt\n@@ -1 +1,2 @@\n X\n+last\n",
    ),
];

/// The change from the commit `from` to `to`, which must be one of [`DIFFS`].
fn diff(directory: &Path, from: &str, to: &str) -> String {
    let tree = |commit: &str| {
        git_try(directory, &["rev-parse", &format!("{commit}^{{tree}}")]).expect("tree")
    };
    let trees = (tree(from), tree(to));
    let (_, _, text) = DIFFS
        .iter()
        .find(|(old, new, _)| trees.0 == *old && trees.1 == *new)
        .unwrap_or_else(|| panic!("no recorded change of {trees:?}"));
    if trees.0 == MAIN {
        format!("{CHECKS}{text}")
    } else {
        (*text).to_owned()
    }
}

/// A Codex that answers `<bin>/codex.answer`, and a Claude that answers
/// `sonnet.json` there, or as Opus, `opus.json`.
pub(super) fn plain(programs: &Programs, bin: &Path) {
    let at = bin.to_owned();
    programs.answer("codex", move |called| {
        std::future::ready(codex(&called, &at.join("codex.answer")))
    });
    let at = bin.to_owned();
    programs.answer("claude", move |called| {
        let name = if is_opus(&called) { "opus" } else { "sonnet" };
        std::future::ready(says(&at.join(format!("{name}.json"))))
    });
}

/// [`super::Owner::counting_clis`]' fakes, which also copy the step directory
/// `dir` to `<bin>/kept` once `<bin>/keep` is there.
pub(super) fn counting(programs: &Programs, bin: &Path, dir: &Path) {
    let (at, step) = (bin.to_owned(), dir.to_owned());
    programs.answer("codex", move |called| {
        let reply =
            begin("codex", &at, &step).unwrap_or_else(|| codex(&called, &at.join("codex.says")));
        std::future::ready(reply)
    });
    let (at, step) = (bin.to_owned(), dir.to_owned());
    programs.answer("claude", move |called| {
        let asked = asked(&called);
        let (name, answer) = if !is_opus(&called) {
            ("sonnet", "sonnet")
        } else if asked.contains("B002") {
            ("judge", "judge2")
        } else if !asked.contains("B001") {
            ("opus", "opus")
        } else if asked.contains("a wish") {
            ("judge", "judge3")
        } else {
            ("judge", "judge1")
        };
        let reply =
            begin(name, &at, &step).unwrap_or_else(|| says(&at.join(format!("{answer}.says"))));
        std::future::ready(reply)
    });
}

/// Count the call of `name`, and keep the step directory if that is asked.
/// The answer, if it is to fail.
fn begin(name: &str, bin: &Path, dir: &Path) -> Option<Reply> {
    let mut calls = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(bin.join("calls"))
        .expect("calls");
    writeln!(calls, "{name}").expect("calls");
    if fs::remove_file(bin.join("keep")).is_ok() {
        copy(dir, &bin.join("kept"));
    }
    let path = bin.join(format!("{name}.fails"));
    let fails = fs::read_to_string(&path).unwrap_or_default();
    let (_, left) = fails.split_once('\n')?;
    fs::write(path, left).expect("fails");
    Some(Reply::exits(1, "down"))
}

fn codex(called: &Called, answer: &Path) -> Reply {
    let mut arguments = called.arguments.iter();
    arguments.find(|word| *word == "--output-last-message");
    fs::copy(answer, arguments.next().expect("an answer's path")).expect("answer");
    Reply::says(format!(
        "{{\"type\":\"thread.started\",\"thread_id\":\"{THREAD}\"}}\n\
         {{\"type\":\"turn.completed\",\"usage\":{{\"input_tokens\":10,\"cached_input_tokens\":4,\"output_tokens\":3}}}}\n"
    ))
}

fn says(answer: &Path) -> Reply {
    Reply::says(fs::read_to_string(answer).expect("answer"))
}

fn is_opus(called: &Called) -> bool {
    called
        .arguments
        .iter()
        .any(|word| word.contains("claude-opus-"))
}

/// The prompt, or the brief that it says to read.
fn asked(called: &Called) -> String {
    let brief = called.stdin.lines().find_map(|line| {
        let (brief, _) = line.strip_prefix("Read ")?.rsplit_once(" first, and do")?;
        Some(brief)
    });
    brief.map_or_else(
        || called.stdin.clone(),
        |brief| fs::read_to_string(brief).expect("brief"),
    )
}

/// Do `act` as each call of `name` starts.
pub(super) fn at_start(
    programs: &Programs,
    name: &'static str,
    act: impl Fn() + Send + Sync + 'static,
) {
    programs.first(name, move || {
        act();
        std::future::ready(())
    });
}
