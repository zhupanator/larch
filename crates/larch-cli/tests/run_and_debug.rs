//! `larch run-and-debug` (#9914) against fake `codex` and `claude` programs
//! first on `PATH`, no real one reachable. `gh` and `glab` are stubs there
//! too, and record any call.
#![cfg(unix)]

use larch_test_support::{AuditPanelClis, CODEX_THREAD};
use std::{
    fs,
    path::PathBuf,
    process::{Command, Stdio},
};
use tempfile::TempDir;

/// The fakes' script: this CLI's `n`th call prints its `n`th answer, with the
/// staged head for `@HEAD@`, after `home/<cli>-<n>.do`. Without an answer the
/// call fails. The staged files of each call are kept in `home/seen`.
const SCRIPT: &str = r#"
cat > "$HOME/stdin"
n=1
while [ -e "$HOME/seen/$name-$n" ]; do n=$((n + 1)); done
mkdir -p "$HOME/seen/$name-$n"
cp .git/scratch/repair-review/* "$HOME/seen/$name-$n/"
printf '%s\n' "$@" > "$HOME/seen/$name-$n/argv"
[ -e "$HOME/$name-$n.do" ] && . "$HOME/$name-$n.do"
[ -e "$HOME/$name-$n.answer" ] || { echo "fixture failure" >&2; exit 1; }
answer() { sed "s|@HEAD@|$(cat .git/scratch/repair-review/heads)|" "$HOME/$name-$n.answer"; }
"#;
const CLAUDE: &str = r#"printf '{"type":"result","subtype":"success","is_error":false,"session_id":"4f1c2a3b-5d6e-4f70-8a9b-0c1d2e3f4a5b","usage":{"input_tokens":5,"output_tokens":2},"result":"%s"}\n' "$(answer | awk '{printf "%s\\n", $0}')""#;

const CLEAN: &str = "heads: @HEAD@\nread: total.sh\nresult: none\nfindings: 0";
const TWO: &str = "heads: @HEAD@\nread: total.sh\n## 1. Empty input still divides by zero\ntotal.sh:2\nThe guard is after the division.\nFix: move the guard up\n## 2. The name is unclear\ntotal.sh:1\nA taste.\nFix: rename it\nfindings: 2";

/// Fake CLIs, a repair's clone whose `HEAD` is the fix, and its bug report.
struct World {
    root: TempDir,
    clis: AuditPanelClis,
    base: String,
}

impl World {
    fn new() -> Self {
        let root = TempDir::new().expect("sandbox");
        for dir in ["bin", "home", "tmp", "plugin", "clone"] {
            fs::create_dir_all(root.path().join(dir)).expect("sandbox dir");
        }
        let clis = AuditPanelClis::install(root.path());
        let mut world = Self {
            root,
            clis,
            base: String::new(),
        };
        world.write("home/claude.sh", &format!("{SCRIPT}{CLAUDE}\n"));
        world.write(
            "home/codex.sh",
            &format!(
                "{SCRIPT}while [ $# -gt 1 ]; do [ \"$1\" = --output-last-message ] && out=\"$2\"; shift; done\nanswer > \"$out\"\necho '{{\"type\":\"thread.started\",\"thread_id\":\"{CODEX_THREAD}\"}}'\necho '{{\"type\":\"turn.completed\",\"usage\":{{\"input_tokens\":10,\"cached_input_tokens\":4,\"output_tokens\":3}}}}'\n"
            ),
        );
        world.write("report.md", "The total of empty input divides by zero.\n");
        world.git(&["init", "-q", "-b", "main"]);
        world.commit("echo $((sum / count))\n");
        world.base = world.git(&["rev-parse", "HEAD"]);
        world.commit("[ \"$count\" -gt 0 ] || exit 0\necho $((sum / count))\n");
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
        let output = Command::new("git")
            .current_dir(self.path("clone"))
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(args)
            .output()
            .expect("git");
        assert!(output.status.success(), "git {args:?}: {output:?}");
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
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

    /// The exit code and the output, both streams, of round `round`.
    fn review(&self, round: &str, answers: Option<&str>) -> (i32, String) {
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
            .arg(self.path("review"))
            .arg("--clone")
            .arg(self.path("clone"))
            .arg("--report")
            .arg(self.path("report.md"))
            .stdin(Stdio::null());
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
        assert!(!self.path("clone/.git/scratch/repair-review").exists());
        said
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

#[test]
fn a_moved_head_or_open_work_is_never_agreed() {
    let world = World::new();
    world.answers("codex-1", CLEAN);
    world.write(
        "home/codex-1.do",
        "git -c user.name=t -c user.email=t@example.invalid commit -q --allow-empty -m moved\n",
    );
    world.ends("1", None, 1, "the clone moved during the review");
    // The round is bound to the head it was asked of.
    world.ends("1", None, 1, "take the next round");
    assert_eq!(world.called("codex"), 1);

    let world = World::new();
    world.write("clone/new.sh", "true\n");
    world.ends("1", None, 1, "commit it first");
    assert_eq!(world.called("codex"), 0);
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

/// The mechanical half of the seeded-bug trial (#9914): the skill stops after
/// its one outside effect, the repair is reviewed to agreement, and the skill
/// goes on from its own continuation. Filing and merging are the session's
/// work, which no scripted reply can show.
#[test]
fn a_seeded_bug_is_repaired_and_its_skill_ends_with_one_outside_effect() {
    const SEEDED: &str = include_str!("fixtures/run-and-debug/average");
    let mut world = World::new();
    let program = "clone/.claude/skills/average/average";
    world.write(
        "clone/.claude/skills/average/SKILL.md",
        include_str!("fixtures/run-and-debug/SKILL.md"),
    );
    world.write(program, SEEDED);
    world.git(&["add", "-A"]);
    world.git(&["commit", "-qm", "the skill"]);
    world.base = world.git(&["rev-parse", "HEAD"]);

    let resolved = |name: &str| {
        let output = Command::new(env!("CARGO_BIN_EXE_larch"))
            .env_clear()
            .env("PATH", world.clis.path())
            .env("HOME", world.path("home"))
            .env("CLAUDE_PLUGIN_ROOT", world.path("plugin"))
            .args(["run-and-debug", "resolve", "--skill", name])
            .arg("--project-dir")
            .arg(world.path("clone"))
            .output()
            .expect("resolve");
        (
            output.status.success(),
            String::from_utf8_lossy(&output.stdout).into_owned(),
        )
    };
    let (ran, said) = resolved("/average");
    assert!(ran && said.contains("skill: average\n"), "{said}");
    assert!(said.contains("parent-context: no"), "{said}");
    // A personal skill that would load in its place stops the debugger.
    world.write("home/.claude/skills/average/SKILL.md", "---\nname: average\n---\n");
    assert!(!resolved("/average").0);
    fs::remove_dir_all(world.path("home/.claude")).expect("personal skill");

    let average = |arguments: &[&str]| {
        let output = Command::new("/bin/sh")
            .arg(world.path(program))
            .args(arguments)
            .current_dir(world.root.path())
            .output()
            .expect("average");
        (
            output.status.success(),
            String::from_utf8_lossy(&output.stdout).into_owned(),
        )
    };
    world.write("numbers", "");
    assert!(!average(&["ledger", "numbers"]).0, "the seeded bug");
    assert_eq!(world.read("ledger"), "announced numbers\n");

    let fix = |guard: &str| SEEDED.replace("echo \"average", &format!("{guard}\necho \"average"));
    let push = |text: &str| {
        world.write(program, text);
        world.git(&["commit", "-qam", "repair"]);
    };
    push(&fix("[ \"$count\" -gt 1 ] || { echo 'no numbers'; exit 0; }"));
    world.answers("codex-1", "heads: @HEAD@\nread: average\n## 1. One number is taken for none\n.claude/skills/average/average:14\nThe guard is -gt 1.\nFix: -gt 0\n## 2. The announcement is made twice\n.claude/skills/average/average:6\nA rerun announces.\nFix: a lock\nfindings: 2");
    world.answers(
        "claude-1",
        "B001 | KEEP | ordinary | average:14 refuses one number\nB002 | DISCARD | false | average:6 is skipped by --resume",
    );
    world.ends("1", None, 0, "open-1.md: 1");
    assert!(!world.read("review/open-1.md").contains("twice"));

    push(&fix("[ \"$count\" -gt 0 ] || { echo 'no numbers'; exit 0; }"));
    world.answers(
        "codex-2",
        "heads: @HEAD@\nsettled: 1\nlater: none\nopen: 0   new: 0",
    );
    world.ends("2", Some("## 1. fixed in the last commit\n"), 0, "agreed ");

    let ended = average(&["--resume", "ledger", "numbers"]);
    assert_eq!(ended, (true, "no numbers\n".to_owned()));
    assert_eq!(world.read("ledger"), "announced numbers\n", "made once");
    world.write("numbers", "4\n");
    assert_eq!(average(&["--resume", "ledger", "numbers"]).1, "average 4\n");
}
