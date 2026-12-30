//! `larch run-and-debug` (#9914) against fake `codex` and `claude` programs
//! first on `PATH`, no real one reachable. `gh` and `glab` are stubs there
//! too, and record any call.
#![cfg(unix)]

use larch_test_support::{
    AuditPanelClis, CODEX_THREAD, RunFolder, git, installed_git, prepared,
};
use std::{
    fs,
    path::PathBuf,
    process::{Command, Stdio},
};

/// The fakes' script: this CLI's `n`th call prints its `n`th answer, with the
/// staged head for `@HEAD@`, after `home/<cli>-<n>.do`. Without an answer the
/// call fails. The staged files of each call, `$stage`, are kept in
/// `home/seen`.
const SCRIPT: &str = r#"
stage=$({ cat; printf '%s\n' "$@"; } | sed -n 's|^Read \(.*\)/brief.md first.*|\1|p' | head -n 1)
n=1
mkdir -p "$HOME/seen"
while ! mkdir "$HOME/seen/$name-$n" 2> "$HOME/mkdir.err"; do n=$((n + 1)); done
cp "$stage"/* "$HOME/seen/$name-$n/"
printf '%s\n' "$@" > "$HOME/seen/$name-$n/argv"
[ -e "$HOME/$name-$n.do" ] && . "$HOME/$name-$n.do"
[ -e "$HOME/$name-$n.answer" ] || { echo "fixture failure" >&2; exit 1; }
answer() { sed "s|@HEAD@|$(cat "$stage/heads")|" "$HOME/$name-$n.answer"; }
"#;
const CLAUDE: &str = r#"printf '{"type":"result","subtype":"success","is_error":false,"session_id":"4f1c2a3b-5d6e-4f70-8a9b-0c1d2e3f4a5b","usage":{"input_tokens":5,"output_tokens":2},"result":"%s"}\n' "$(answer | awk '{printf "%s\\n", $0}')""#;

const CLEAN: &str = "heads: @HEAD@\nread: total.sh\nresult: none\nfindings: 0";
const TWO: &str = "heads: @HEAD@\nread: total.sh\n## 1. Empty input still divides by zero\ntotal.sh:2\nThe guard is after the division.\nFix: move the guard up\n## 2. The name is unclear\ntotal.sh:1\nA taste.\nFix: rename it\nfindings: 2";

/// Who commits.
const IDENTITY: [&str; 4] = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"];

/// Fake CLIs, a repair's clone whose `HEAD` is the fix, and its bug report.
struct World {
    root: RunFolder,
    clis: AuditPanelClis,
    base: String,
}

impl World {
    fn new() -> Self {
        let (root, base) = prepared("", |root| {
            for dir in ["bin", "home", "tmp", "plugin", "clone"] {
                fs::create_dir_all(root.join(dir)).expect("sandbox dir");
            }
            let clone = root.join("clone");
            let commit = |text: &str| {
                fs::write(clone.join("total.sh"), text).expect("total.sh");
                installed_git(&clone, &["add", "-A"]);
                installed_git(&clone, &[&IDENTITY[..], &["commit", "-qm", "a change"]].concat());
                installed_git(&clone, &["rev-parse", "HEAD"])
            };
            installed_git(&clone, &["init", "-q", "-b", "main"]);
            let base = commit("echo $((sum / count))\n");
            commit("[ \"$count\" -gt 0 ] || exit 0\necho $((sum / count))\n");
            base
        });
        let clis = AuditPanelClis::install(root.path());
        let world = Self { root, clis, base };
        world.write("home/claude.sh", &format!("{SCRIPT}{CLAUDE}\n"));
        world.write(
            "home/codex.sh",
            &format!(
                "{SCRIPT}while [ $# -gt 1 ]; do [ \"$1\" = --output-last-message ] && out=\"$2\"; shift; done\nanswer > \"$out\"\necho '{{\"type\":\"thread.started\",\"thread_id\":\"{CODEX_THREAD}\"}}'\necho '{{\"type\":\"turn.completed\",\"usage\":{{\"input_tokens\":10,\"cached_input_tokens\":4,\"output_tokens\":3}}}}'\n"
            ),
        );
        world.write("report.md", "The total of empty input divides by zero.\n");
        world
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    fn write(&self, name: &str, text: &str) {
        let path = self.path(name);
        fs::create_dir_all(path.parent().expect("parent")).expect("dirs");
        fs::write(path, text).expect("file");
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.path(name)).unwrap_or_else(|error| panic!("{name}: {error}"))
    }

    fn git(&self, args: &[&str]) -> String {
        self.git_in("clone", args)
    }

    fn git_in(&self, dir: &str, args: &[&str]) -> String {
        git(&self.path(dir), &[&IDENTITY[..], args].concat())
    }

    /// The clone's new head, with `text` as its `total.sh`.
    fn commit(&self, text: &str) -> String {
        self.write("clone/total.sh", text);
        self.git(&["add", "-A"]);
        self.git(&["commit", "-qm", "a change"]);
        self.git(&["rev-parse", "HEAD"])
    }

    /// The answer of `call`, as `codex-1`.
    fn answers(&self, call: &str, body: &str) {
        let text = if call.starts_with("codex") {
            format!("I read it.\n<<<IMPLEMENT-EPIC-ANSWER\n{body}\nIMPLEMENT-EPIC-ANSWER>>>\n")
        } else {
            format!("{body}\n")
        };
        self.write(&format!("home/{call}.answer"), &text);
    }

    /// The command of round `round`, its directory and report by name.
    fn command(&self, round: &str, dir: &str, report: &str) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_larch"));
        command
            .env_clear()
            .env("PATH", self.clis.path())
            .env("HOME", self.path("home"))
            .env("TMPDIR", self.path("tmp"))
            .env("CLAUDE_PLUGIN_ROOT", self.path("plugin"))
            .env("LARCH_EXTERNAL_AUTH_RETRIES", "1")
            .env("LARCH_IMPLEMENT_EPIC_GRACE_SECONDS", "0.2")
            .current_dir(self.root.path())
            .args(["run-and-debug", "review", "--base", &self.base])
            .args(["--round", round, "--dir"])
            .arg(self.path(dir))
            .arg("--clone")
            .arg(self.path("clone"))
            .arg("--report")
            .arg(self.path(report))
            .stdin(Stdio::null());
        command
    }

    /// The exit code and the output, both streams, of round `round`.
    fn review(&self, round: &str, answers: Option<&str>) -> (i32, String) {
        self.review_with(round, answers, &[])
    }

    fn review_with(
        &self,
        round: &str,
        answers: Option<&str>,
        variables: &[(&str, &str)],
    ) -> (i32, String) {
        let mut command = self.command(round, "review", "report.md");
        command.envs(variables.iter().copied());
        if let Some(text) = answers {
            self.write("answers.md", text);
            command.arg("--answers").arg(self.path("answers.md"));
        }
        let output = command.output().expect("run-and-debug review");
        (
            output.status.code().unwrap_or(-1),
            format!(
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            ),
        )
    }

    /// Round `round` must exit `code` with `end` in its last line.
    fn ends(&self, round: &str, answers: Option<&str>, code: i32, end: &str) -> String {
        let (given, said) = self.review(round, answers);
        assert_eq!(given, code, "{said}");
        assert!(
            said.lines().last().is_some_and(|line| line.contains(end)),
            "no `{end}` last: {said}"
        );
        assert_eq!(self.clis.forge_calls(), "");
        assert_eq!(self.stages(), 0, "{said}");
        said
    }

    /// How many staging directories the clone holds.
    fn stages(&self) -> usize {
        fs::read_dir(self.path("clone/.git/scratch")).map_or(0, Iterator::count)
    }

    /// How many calls the fake `cli` was given.
    fn called(&self, cli: &str) -> usize {
        (1..9)
            .take_while(|n| self.path(&format!("home/seen/{cli}-{n}")).exists())
            .count()
    }
}

#[test]
fn a_clean_review_agrees_without_a_judge_and_is_not_repeated() {
    let world = World::new();
    world.answers("codex-1", CLEAN);
    let agreed = format!("agreed {}", world.git(&["rev-parse", "HEAD"]));
    world.ends("1", None, 0, &agreed);
    world.ends("1", None, 0, &agreed);
    assert_eq!((world.called("codex"), world.called("claude")), (1, 0));
    assert_eq!(world.read("home/seen/codex-1/report.md"), world.read("report.md"));
    assert!(world.read("home/seen/codex-1/diff.patch").contains("-gt 0"));
    assert!(world.read("home/seen/codex-1/argv").contains("gpt-6.3-astra"));
}

#[test]
fn only_a_kept_finding_stays_open_and_its_fix_settles_it() {
    let world = World::new();
    world.answers("codex-1", TWO);
    world.answers(
        "claude-1",
        "B001 | KEEP | ordinary | total.sh:2 divides first\nB002 | DISCARD | minor | a taste",
    );
    world.ends("1", None, 0, "open-1.md: 1");
    let open = world.read("review/open-1.md");
    assert!(open.contains("## 1. blocking: Empty input") && !open.contains("unclear"), "{open}");
    // The judge is not told who raised a claim, nor given the reviewer's file.
    assert!(!world.path("home/seen/claude-1/findings.md").exists());

    // A finding without an answer starts no call.
    world.ends("2", Some(""), 1, "finding 1 is open and has no answer");
    assert_eq!(world.called("codex"), 1);
    let head = world.commit("[ \"0$count\" -gt 0 ] || exit 0\necho $((sum / count))\n");
    world.answers("codex-2", "heads: @HEAD@\nsettled: 1\nlater: none\nopen: 0   new: 0");
    world.ends("2", Some("## 1. fixed in the last commit\n"), 0, &format!("agreed {head}"));
    assert_eq!(world.called("claude"), 1, "no new claim, no judge");
    assert_eq!(world.read("home/seen/codex-2/highest"), "2\n");
    assert!(world.read("home/seen/codex-2/fix.patch").contains("0$count"));
}

#[test]
fn a_check_keeps_a_dispute_open_and_sorts_its_new_finding() {
    let world = World::new();
    world.answers("codex-1", TWO);
    world.answers(
        "claude-1",
        "B001 | KEEP | ordinary | total.sh:2\nB002 | DISCARD | minor | a taste",
    );
    world.ends("1", None, 0, "open-1.md: 1");
    world.commit("[ \"$count\" -gt 1 ] || exit 0\necho $((sum / count))\n");
    world.answers("codex-2", "heads: @HEAD@\nsettled: none\nlater: none\n## 1. blocking: Empty input still divides by zero (open after round 2)\ntotal.sh:2\nThe evidence shows nothing.\nFix: move the guard up\n## 3. One line prints nothing (new)\ntotal.sh:1\nThe guard is now 1.\nFix: 0\n## 4. A word (new)\ntotal.sh:1\nTaste.\nFix: none\nopen: 1   new: 2");
    world.answers(
        "claude-2",
        "B001 | KEEP | harm | total.sh:1 drops a line\nB002 | DISCARD | false | no such word",
    );
    world.ends("2", Some("## 1. disputed: total.sh:1 guards it\n"), 0, "open-2.md: 2");
    let open = world.read("review/open-2.md");
    assert!(open.contains("## 1. blocking: Empty") && open.contains("## 3. blocking: One line"), "{open}");
    assert!(!open.contains("## 4."), "{open}");
}

/// The form with grades, which the answer's grammar still takes.
#[test]
fn a_graded_answer_is_read_again_in_the_next_rounds() {
    let world = World::new();
    world.answers("codex-1", "heads: @HEAD@\nread: total.sh\n## 1. blocking: Empty input still divides by zero\ntotal.sh:2\nThe guard is after the division.\nFix: move the guard up\n## 2. not blocking: The name is unclear\ntotal.sh:1\nWhy.\nFix: rename it\nblocking: 1   not blocking: 1");
    let keep = "B001 | KEEP | ordinary | total.sh:2\nB002 | KEEP | ordinary | total.sh:1";
    world.answers("claude-1", keep);
    world.ends("1", None, 0, "open-1.md: 2");
    assert!(world.read("review/findings-1-codex.md").contains("## 2. not blocking: "));
    world.ends("1", None, 0, "open-1.md: 2");

    world.commit("exit 0\n");
    world.answers("codex-2", "heads: @HEAD@\nsettled: 1,2\nlater: none\n## 3. not blocking: Nothing is printed (new)\ntotal.sh:1\nWhy.\nFix: print 0\nblocking: 0   not blocking: 1");
    world.answers("claude-2", "B001 | KEEP | ordinary | total.sh:1");
    let fixed = "## 1. fixed in it\n## 2. fixed in it\n";
    world.ends("2", Some(fixed), 0, "open-2.md: 1");
    let head = world.commit("echo 0\n");
    world.answers("codex-3", "heads: @HEAD@\nsettled: 3\nlater: none\nopen: 0   new: 0");
    world.ends("3", Some("## 3. fixed in it\n"), 0, &format!("agreed {head}"));
    assert_eq!((world.called("codex"), world.called("claude")), (3, 2));
}

#[test]
fn an_older_defect_is_listed_and_holds_nothing() {
    let world = World::new();
    world.answers("codex-1", TWO);
    world.answers(
        "claude-1",
        "B001 | FILE | older | total.sh:2 was so before\nB002 | DISCARD | minor | a taste",
    );
    let said = world.ends("1", None, 0, "agreed ");
    assert!(said.contains("older-1.md"), "{said}");
    assert!(world.read("review/older-1.md").contains("## Empty input"));
}

#[test]
fn findings_no_judge_could_sort_all_stay_open() {
    let world = World::new();
    world.answers("codex-1", TWO);
    let said = world.ends("1", None, 0, "open-1.md: 2");
    assert!(said.contains("unfiltered: "), "{said}");
    let calls = world.called("claude");
    world.ends("1", None, 0, "open-1.md: 2");
    assert_eq!(world.called("claude"), calls, "its calls are spent once");
}

#[test]
fn no_review_is_no_agreement() {
    let world = World::new();
    world.answers("codex-1", "heads: @HEAD@\nit looks fine");
    let said = world.ends("1", None, 2, "failed ");
    assert!(said.contains("malformed answer"), "{said}");
    assert_eq!(world.called("codex"), 2);
    assert!(!world.path("review/open-1.md").exists());
    world.ends("2", None, 1, "round 1 has not ended");

    // The same round again asks once more, and goes on to its end.
    world.answers("codex-3", CLEAN);
    world.ends("1", None, 0, "agreed ");
}

#[test]
fn a_login_that_ended_is_asked_once() {
    let world = World::new();
    world.write("home/codex-1.do", "echo 'Not logged in' >&2\nexit 1\n");
    world.ends("1", None, 2, "not logged in");
    assert_eq!(world.called("codex"), 1);
    assert!(!world.path("review/open-1.md").exists());
}

const MOVES: &str =
    "git -c user.name=t -c user.email=t@example.invalid commit -q --allow-empty -m moved\n";

#[test]
fn a_head_that_moved_in_round_1_is_reviewed_again_to_agreement() {
    let world = World::new();
    world.answers("codex-1", CLEAN);
    world.write("home/codex-1.do", MOVES);
    world.ends("1", None, 1, "run round 1 again");
    assert!(!world.path("review/open-1.md").exists());

    world.answers("codex-2", CLEAN);
    let agreed = format!("agreed {}", world.git(&["rev-parse", "HEAD"]));
    let said = world.ends("1", None, 0, &agreed);
    assert!(said.contains("aside-1-1: another head"), "{said}");
    assert!(world.path("review/aside-1-1/findings-1-codex.md").exists());
    assert_eq!(world.called("codex"), 2);

    // An ended round's result stands: a later commit takes the next round.
    let head = world.commit("exit 0\n");
    world.ends("1", None, 1, "take the next round");
    world.answers("codex-3", "heads: @HEAD@\nsettled: none\nlater: none\nopen: 0   new: 0");
    world.ends("2", None, 0, &format!("agreed {head}"));
}

#[test]
fn a_head_that_moved_in_a_check_is_checked_again_to_agreement() {
    let world = World::new();
    world.answers("codex-1", TWO);
    world.answers(
        "claude-1",
        "B001 | KEEP | ordinary | total.sh:2\nB002 | DISCARD | minor | a taste",
    );
    world.ends("1", None, 0, "open-1.md: 1");
    world.commit("[ \"0$count\" -gt 0 ] || exit 0\necho $((sum / count))\n");
    let settled = "heads: @HEAD@\nsettled: 1\nlater: none\nopen: 0   new: 0";
    world.answers("codex-2", settled);
    world.write("home/codex-2.do", MOVES);
    let answers = Some("## 1. fixed in the last commit\n");
    world.ends("2", answers, 1, "run round 2 again");

    // A review that failed leaves its round open to the next commit too.
    let head = world.commit("[ \"0$count\" -gt 0 ] || exit 0\necho \"$((sum / count))\"\n");
    world.ends("2", answers, 2, "failed ");
    let calls = world.called("codex");
    world.answers(&format!("codex-{}", calls + 1), settled);
    world.ends("2", answers, 0, &format!("agreed {head}"));
    // It is still the check of round 1's list.
    assert!(world.read(&format!("home/seen/codex-{}/findings.md", calls + 1)).starts_with("## 1. "));
}

#[test]
fn open_work_is_never_agreed() {
    let world = World::new();
    world.write("clone/new.sh", "true\n");
    world.ends("1", None, 1, "commit it first");
    assert_eq!(world.called("codex"), 0);
}

/// A saved answer counts only for the inputs that produced it (I-Stale-1).
#[test]
fn a_saved_answer_that_is_not_this_rounds_is_asked_again() {
    let world = World::new();
    let head = world.git(&["rev-parse", "HEAD"]);
    let clean = |head: &str| format!("heads: {head}\nread: total.sh\nresult: none\n");
    // No record says what these answer.
    for (at, orphan) in [String::new(), clean(&head)].iter().enumerate() {
        world.write("review/findings-1-codex.md", orphan);
        let _open = fs::remove_file(world.path("review/open-1.md"));
        let _record = fs::remove_file(world.path("review/inputs-1.md"));
        world.answers(&format!("codex-{}", at + 1), CLEAN);
        let said = world.ends("1", None, 0, "agreed ");
        assert!(said.contains("no inputs-1.md says"), "{said}");
        assert_eq!(world.called("codex"), at + 1);
    }
    // The record is there, and the answer is empty, or of another head.
    for (at, stale) in [String::new(), clean(&world.base)].iter().enumerate() {
        fs::remove_file(world.path("review/open-1.md")).expect("not ended");
        world.write("review/findings-1-codex.md", stale);
        world.answers(&format!("codex-{}", at + 3), CLEAN);
        let said = world.ends("1", None, 0, "agreed ");
        assert!(said.contains("findings-1-codex.md: "), "{said}");
        assert_eq!(world.called("codex"), at + 3);
    }
    // A round that has ended is never quietly redone, nor its list believed.
    world.write("review/findings-1-codex.md", "");
    world.ends("1", None, 1, "is not what round 1's files make");
    world.ends("2", None, 1, "is not what round 1's files make");
    assert_eq!(world.called("codex"), 4);
}

#[test]
fn a_check_refuses_a_list_its_last_round_did_not_make() {
    let world = World::new();
    world.answers("codex-1", TWO);
    world.answers(
        "claude-1",
        "B001 | KEEP | ordinary | total.sh:2\nB002 | DISCARD | minor | a taste",
    );
    world.ends("1", None, 0, "open-1.md: 1");
    let open = world.read("review/open-1.md");
    world.write("review/open-1.md", "");
    world.ends("2", None, 1, "it holds another list");
    world.write("review/open-1.md", &open);
    fs::remove_file(world.path("review/inputs-1.md")).expect("record");
    world.ends("2", Some("## 1. fixed\n"), 1, "no inputs-1.md");
    assert_eq!(world.called("codex"), 1);
}

#[test]
fn no_setting_changes_the_repairs_reviewer() {
    let world = World::new();
    world.write(
        "pins.tsv",
        "role\tcli\tmodel\teffort\nreview\tcodex\tgpt-5-other\tlow\ncheck\tcodex\tgpt-5-other\tlow\nsort\topus\tclaude-opus-5-6\tmedium\nsort\tsonnet\tclaude-sonnet-5-6\thigh\n",
    );
    let pins = world.path("pins.tsv");
    let setting = [(
        "LARCH_IMPLEMENT_EPIC_REVIEWERS",
        pins.to_str().expect("path"),
    )];
    world.answers("codex-1", CLEAN);
    let (code, said) = world.review_with("1", None, &setting);
    assert_eq!(code, 0, "{said}");
    world.commit("exit 0\n");
    world.answers("codex-2", "heads: @HEAD@\nsettled: none\nlater: none\nopen: 0   new: 0");
    let (code, said) = world.review_with("2", None, &setting);
    assert_eq!(code, 0, "{said}");
    for call in ["codex-1", "codex-2"] {
        let argv = world.read(&format!("home/seen/{call}/argv"));
        assert!(
            argv.contains("gpt-6.3-astra") && argv.contains("high") && !argv.contains("other"),
            "{argv}"
        );
    }
}

#[test]
fn two_reviews_in_one_clone_each_read_their_own_report() {
    let world = World::new();
    world.write("other.md", "Another bug.\n");
    for call in ["codex-1", "codex-2"] {
        world.answers(call, CLEAN);
        // Each call reads its files again once both have staged theirs.
        world.write(
            &format!("home/{call}.do"),
            "t=0; while [ ! -e \"$HOME/seen/codex-2/argv\" ] && [ $t -lt 300 ]; do sleep 0.1; t=$((t + 1)); done\nsleep 0.3\ncp \"$stage/report.md\" \"$HOME/seen/$name-$n/later.md\"\n",
        );
    }
    let reviews = [("review", "report.md"), ("review-2", "other.md")].map(|(dir, report)| {
        let mut command = world.command("1", dir, report);
        command.stdout(Stdio::null()).stderr(Stdio::null());
        command.spawn().expect("review")
    });
    for mut review in reviews {
        assert!(review.wait().expect("ended").success());
    }
    let mut read: Vec<String> = ["codex-1", "codex-2"]
        .map(|call| {
            let later = world.read(&format!("home/seen/{call}/later.md"));
            assert_eq!(later, world.read(&format!("home/seen/{call}/report.md")));
            later
        })
        .into();
    read.sort();
    assert_eq!(read, [world.read("other.md"), world.read("report.md")]);
    assert_eq!(world.stages(), 0);
}

#[test]
fn a_second_review_in_one_directory_is_refused() {
    let world = World::new();
    world.answers("codex-1", CLEAN);
    world.write(
        "home/codex-1.do",
        "t=0; while [ ! -e \"$HOME/go\" ] && [ $t -lt 300 ]; do sleep 0.1; t=$((t + 1)); done\n",
    );
    let mut first = world.command("1", "review", "report.md");
    let mut first = first.stdout(Stdio::null()).spawn().expect("review");
    while world.called("codex") == 0 {
        assert!(first.try_wait().expect("running").is_none());
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let (code, said) = world.review("1", None);
    world.write("home/go", "");
    assert!(first.wait().expect("ended").success());
    assert!(code == 1 && said.contains("another review is running"), "{said}");
    assert_eq!(world.called("codex"), 1);
}

#[test]
fn a_linked_lock_is_refused_and_its_destination_kept() {
    let world = World::new();
    world.write("elsewhere", "text\n");
    fs::create_dir(world.path("review")).expect("dir");
    let lock = world.path("review/.lock");
    std::os::unix::fs::symlink(world.path("elsewhere"), &lock).expect("link");
    world.ends("1", None, 1, "/.lock: ");
    assert_eq!(world.read("elsewhere"), "text\n");
    fs::remove_file(&lock).expect("link");
    fs::create_dir(&lock).expect("dir");
    world.ends("1", None, 1, "/.lock: ");
    assert_eq!(world.called("codex"), 0);
}

#[test]
fn a_linked_scratch_directory_is_refused() {
    let world = World::new();
    world.write("elsewhere/kept", "text\n");
    std::os::unix::fs::symlink(world.path("elsewhere"), world.path("clone/.git/scratch"))
        .expect("link");
    let (code, said) = world.review("1", None);
    assert!(code == 1 && said.contains("leads out of its clone by a link"), "{said}");
    assert_eq!(world.called("codex"), 0);
    let left = fs::read_dir(world.path("elsewhere")).expect("dir").count();
    assert_eq!(left, 1);
}

#[test]
fn a_stopped_review_goes_on_without_a_second_paid_call() {
    let world = World::new();
    world.answers("codex-1", TWO);
    world.write("home/claude-1.do", "kill -TERM \"$(cat \"$HOME/larch\")\"; sleep 30\n");
    // The fake Codex's grandparent may be a shell, so the pid comes from ps.
    world.write(
        "home/codex-1.do",
        "p=$PPID; while [ \"$(basename \"$(ps -o comm= -p \"$p\")\")\" != larch ]; do p=$(ps -o ppid= -p \"$p\" | tr -d ' '); done; echo \"$p\" > \"$HOME/larch\"\n",
    );
    world.ends("1", None, 2, "failed stopped");
    world.answers(
        "claude-2",
        "B001 | DISCARD | false | a guard\nB002 | DISCARD | minor | a taste",
    );
    world.ends("1", None, 0, "agreed ");
    assert_eq!((world.called("codex"), world.called("claude")), (1, 2));
}

/// The seeded skill, in the operator's checkout and in the repair's clone.
const PROGRAM: &str = ".claude/skills/average/average";
/// A new bug joins an open issue not yet started (#10054). This is the
/// session's judgment, so only the text that tells it can be tested here: a
/// small bug, one whose only match has started, one too large to join, and
/// what stays private or an epic session's own.
#[test]
fn the_skill_says_when_a_bug_joins_an_open_issue() {
    let skill = include_str!("../../../skills/run-and-debug/SKILL.md");
    for part in [
        "**Add it to an open issue** where it fits",
        "must report only bugs of this skill or its tools",
        "its work must not have started: no agent, branch, PR, plan or title such as `[IMPLEMENTING]`",
        "its title must cover this one too",
        "put the whole report in a comment, with `\"${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh\" tracking-issue append-comment --issue <n> --repo <owner>/<repo> --body-file <file>`",
        "**Otherwise file it** through `/larch:issue`: when no such issue fits, or the bug would make one too large.",
        "Give the issue a title that names the area, not the one symptom",
        "On GitLab, where larch has no command that adds to an issue, always file through `/larch:issue`, and put bugs not filed yet that fit together into one new issue.",
        "One issue is one repair.",
        "Count each bug of a combined issue on its own",
        "never add one to a public issue",
        "The session alone adds bugs to the issues of its steps.",
    ] {
        assert!(skill.contains(part), "{part}");
    }
}

/// Typed at the terminal, the documented form loads the target beside this
/// skill and gives both the target's arguments (#10080). Claude Code does
/// that, so only the text that tells the agent what to do can be tested here.
#[test]
fn the_skill_takes_a_target_that_the_same_message_loaded() {
    let skill = include_str!("../../../skills/run-and-debug/SKILL.md");
    for part in [
        "That skill is the target, and `$ARGUMENTS` are its arguments.",
        "the first after this one is the target only if that is certain. Otherwise ask.",
        "**Neither:** ask which skill is meant.",
        "Do nothing of the target's, its lifecycle included, before the command below accepts its name.",
        "After a refusal, follow none of a text already loaded",
        "`Base directory for this skill`, which must be the resolved file's.",
        "Don't load it a second time, and don't ask for it to be typed again",
        "follow it as if `--lifecycle-parent-context` and this run's `CONTEXT_FILE` came before them, so that its run has this one as its parent.",
    ] {
        assert!(skill.contains(part), "{part}");
    }
}

/// A named target has no text to check until the Skill tool loads it, and a
/// stacked one is loaded already: each is checked before it is followed.
#[test]
fn the_skill_checks_the_loaded_directory_before_following_either_target() {
    let skill = include_str!("../../../skills/run-and-debug/SKILL.md");
    let (_, start) = skill.split_once("Start the target:").expect("start");
    for (branch, steps) in [
        (
            "- **Named:** ",
            [
                "invoke it here via the Skill tool",
                "As soon as its text loads, before you follow any of it, check its base directory.",
                "On a mismatch, stop and follow none of it.",
            ],
        ),
        (
            "- **Stacked:** ",
            [
                "check the loaded text's base directory first.",
                "On a mismatch, stop and follow none of it.",
                "Follow the loaded text with its arguments unchanged.",
            ],
        ),
    ] {
        let mut rest = start
            .lines()
            .find_map(|line| line.strip_prefix(branch))
            .expect(branch);
        for step in steps {
            (_, rest) = rest.split_once(step).expect(step);
        }
    }
}

/// When a combined issue's repair starts (#10107): the session's judgment
/// too, so the text must give each case one action.
#[test]
fn the_skill_says_when_a_repair_starts() {
    let skill = include_str!("../../../skills/run-and-debug/SKILL.md");
    for part in [
        "**At once**, whatever its size, when it holds a bug that blocks the target with no safe workaround, or whose fix a patched copy needs.",
        "**Not yet**, while it holds only very small work. Leave it open and unstarted, so that later bugs can join.",
        "at any point of the run and beside the target and other repairs, once it holds enough for one coherent PR",
        "not the number of bugs",
        "no agent, open PR or issue under way has the same files or behavior in hand",
        "the target allows repairs now. Otherwise the issue waits and goes on collecting.",
        "**At the end**, when the target's work is over, whatever its size.",
        "None is dropped as too small.",
        "Start no repair between its mandatory waits.",
        "leave the repair and its start there",
    ] {
        assert!(skill.contains(part), "{part}");
    }
}

const SEEDED: &str = include_str!("fixtures/run-and-debug/average");

impl World {
    /// Give the skill to `origin.git`, with `checkout` the operator's clone of
    /// it and `clone` the repair's, on a branch of its own.
    fn seed(&mut self) {
        self.write(
            "clone/.claude/skills/average/SKILL.md",
            include_str!("fixtures/run-and-debug/SKILL.md"),
        );
        self.write(&format!("clone/{PROGRAM}"), SEEDED);
        self.git(&["add", "-A"]);
        self.git(&["commit", "-qm", "the skill"]);
        self.base = self.git(&["rev-parse", "HEAD"]);
        self.git_in(".", &["init", "-q", "--bare", "-b", "main", "origin.git"]);
        let origin = self.path("origin.git");
        self.git(&["remote", "add", "origin", origin.to_str().expect("UTF-8")]);
        self.git(&["push", "-q", "origin", "main"]);
        self.git_in(".", &["clone", "-q", "origin.git", "checkout"]);
        self.git(&["checkout", "-q", "-b", "repair"]);
    }

    /// Whether the operator's checkout may run `name`, and what is said.
    fn resolved(&self, name: &str) -> (bool, String) {
        let output = Command::new(env!("CARGO_BIN_EXE_larch"))
            .env_clear()
            .envs(larch_test_support::coverage_profile())
            .env("PATH", self.clis.path())
            .env("HOME", self.path("home"))
            .env("CLAUDE_PLUGIN_ROOT", self.path("plugin"))
            .args(["run-and-debug", "resolve", "--skill", name])
            .arg("--project-dir")
            .arg(self.path("checkout"))
            .output()
            .expect("resolve");
        (
            output.status.success(),
            String::from_utf8_lossy(&output.stdout).into_owned(),
        )
    }

    /// Run the operator's own copy of the skill.
    fn average(&self, arguments: &[&str]) -> (bool, String) {
        let output = Command::new("/bin/sh")
            .arg(self.path("checkout").join(PROGRAM))
            .args(arguments)
            .current_dir(self.root.path())
            .output()
            .expect("average");
        (
            output.status.success(),
            String::from_utf8_lossy(&output.stdout).into_owned(),
        )
    }

    /// Commit the skill with `guard` before its division, and push it.
    fn repair(&self, guard: &str) -> String {
        let text = SEEDED.replace("echo \"average", &format!("{guard}\necho \"average"));
        self.write(&format!("clone/{PROGRAM}"), &text);
        self.git(&["commit", "-qam", "repair"]);
        self.git(&["push", "-q", "origin", "repair"]);
        self.git(&["rev-parse", "HEAD"])
    }
}

/// The mechanical half of the seeded-bug trial (#9914): the skill stops after
/// its one outside effect, the repair is reviewed to agreement in a clone of
/// its own and merged at the agreed head, and the skill goes on from its own
/// continuation once the merge is in the checkout. What is filed, and whether
/// CI and approvals allow the merge, is the session's work, which no scripted
/// reply can show.
#[test]
fn a_seeded_bug_is_repaired_and_its_skill_ends_with_one_outside_effect() {
    let mut world = World::new();
    world.seed();
    let (ran, said) = world.resolved("/average");
    assert!(ran && said.contains("skill: average\n"), "{said}");
    assert!(said.contains("parent-context: no"), "{said}");
    // A personal skill that would load in its place stops the debugger.
    world.write("home/.claude/skills/average/SKILL.md", "---\nname: average\n---\n");
    assert!(!world.resolved("/average").0);
    fs::remove_dir_all(world.path("home/.claude")).expect("personal skill");

    world.write("numbers", "");
    assert!(!world.average(&["ledger", "numbers"]).0, "the seeded bug");
    assert_eq!(world.read("ledger"), "announced numbers\n");

    let refused = world.repair("[ \"$count\" -gt 1 ] || { echo 'no numbers'; exit 0; }");
    world.answers("codex-1", "heads: @HEAD@\nread: average\n## 1. One number is taken for none\n.claude/skills/average/average:14\nThe guard is -gt 1.\nFix: -gt 0\n## 2. The announcement is made twice\n.claude/skills/average/average:6\nA rerun announces.\nFix: a lock\nfindings: 2");
    world.answers(
        "claude-1",
        "B001 | KEEP | ordinary | average:14 refuses one number\nB002 | DISCARD | false | average:6 is skipped by --resume",
    );
    world.ends("1", None, 0, "open-1.md: 1");
    assert!(!world.read("review/open-1.md").contains("twice"));

    let head = world.repair("[ \"$count\" -gt 0 ] || { echo 'no numbers'; exit 0; }");
    world.answers(
        "codex-2",
        "heads: @HEAD@\nsettled: 1\nlater: none\nopen: 0   new: 0",
    );
    let said = world.ends("2", Some("## 1. fixed in the last commit\n"), 0, "agreed ");
    let agreed = said
        .lines()
        .last()
        .and_then(|line| line.strip_prefix("agreed "))
        .expect("the agreed head");
    assert!(agreed == head && agreed != refused);

    // Nothing is merged before the agreement, and then exactly its head.
    let merged = || world.git_in("origin.git", &["rev-parse", "main"]);
    assert_eq!(merged(), world.base);
    world.git(&["push", "-q", "origin", &format!("{agreed}:refs/heads/main")]);
    assert_eq!(merged(), head);

    // The checkout still has the bug until the merge is brought in.
    let resume = ["--resume", "ledger", "numbers"];
    assert!(!world.average(&resume).0, "the merge alone repairs no checkout");
    let checkout = world.path("checkout");
    installed_git(&checkout, &["pull", "-q", "--ff-only"]);
    assert_eq!(installed_git(&checkout, &["rev-parse", "HEAD"]), head);
    assert_eq!(world.average(&resume), (true, "no numbers\n".to_owned()));
    assert_eq!(world.read("ledger"), "announced numbers\n", "made once");
    world.write("numbers", "4\n");
    assert_eq!(world.average(&resume).1, "average 4\n");
}
