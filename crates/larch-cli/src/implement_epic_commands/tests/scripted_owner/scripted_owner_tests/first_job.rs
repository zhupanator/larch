//! `review-first`'s job (#9799) on both fake forges, by the scripted owner's
//! own fake Codex and Claude. The job runs inline, as the command line that
//! `review-first` starts it with, and can be cut off at each point where a
//! killed process would leave the round.

use super::{Owner, git, implement, last, references};
use crate::implement_epic_commands::{
    Outcome, ReviewCliArgs, ReviewFirstArgs, ReviewPanelArgs, Verb,
    review_cli::panel::{in_turn, noticed, review_panel_with},
    review_first::{dispatch::Effects, review_first_at},
};
use larch_core::implement_epic::forge::ForgeKind;
use larch_test_support::{CallHook, FakeRunForge};
use std::{
    cell::{Cell, RefCell},
    fs,
    os::unix::fs::PermissionsExt as _,
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
    path::{Path, PathBuf},
    sync::Arc,
};

/// Where the next job is cut off. The number is that of the job's reviewer
/// call, from 1.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Cut {
    /// Started, with its reply lost before it did anything.
    AtOnce,
    /// Before the call.
    Before(u32),
    /// While the call's CLI runs, which nothing says the end of.
    During(u32),
    /// With the call's answer written and its post not sent.
    Unposted(u32),
    /// With the answer's post sent and its reply lost: the job itself ends.
    ReplyLost(u32),
    /// With the call's usage row in its own record only.
    Usage(u32),
    /// After the call.
    After(u32),
}

/// The jobs of `review-first` that the test ran, and what happens to the next.
#[derive(Default)]
pub struct Jobs {
    cut: Cell<Option<Cut>>,
    calls: Cell<u32>,
    started: RefCell<Vec<String>>,
    live: RefCell<Vec<String>>,
}

/// The words a cut's unwinding carries: any other panic is a test's failure.
const CUT: &str = "the job is cut off";

fn cut_off() -> ! {
    // No panic message: nothing went wrong.
    resume_unwind(Box::new(CUT));
}

/// Copy all of `from` but the clones into `to`.
fn copy(from: &Path, to: &Path) {
    fs::create_dir_all(to).expect("copy");
    for entry in fs::read_dir(from).expect("dir").flatten() {
        if entry.file_name() == "clones" {
            continue;
        }
        let target = to.join(entry.file_name());
        if entry.file_type().expect("type").is_dir() {
            copy(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).expect("copy");
        }
    }
}

/// Make `dir` what `copy` kept at `from`, its clones aside.
fn restore(from: &Path, dir: &Path) {
    for entry in fs::read_dir(dir).expect("dir").flatten() {
        if entry.file_name() == "clones" {
            continue;
        }
        if entry.file_type().expect("type").is_dir() {
            fs::remove_dir_all(entry.path()).expect("remove");
        } else {
            fs::remove_file(entry.path()).expect("remove");
        }
    }
    copy(from, dir);
}

impl Owner {
    /// `review-first` with its job run inline and its panel by the fakes.
    pub(super) fn review_first(&self, args: &ReviewFirstArgs) -> Verb {
        let start = |dir: &Path, name: &str, words: &[String]| {
            self.run_job(dir, name, words);
            Ok(format!("BGJOB_STATUS=STARTED\nBGJOB_STEP={name}\n"))
        };
        let live = |_: &Path| Ok(self.jobs.live.borrow().clone());
        let clone = |args: &_| crate::implement_epic_commands::clone::clone_verb(args);
        let panel = |args: &_, held: &[String]| {
            review_panel_with(
                args,
                held,
                |args, dir, parts| {
                    in_turn(|call| noticed(args, self.job_call(call)), args, dir, parts)
                },
                |sort| self.sorted(sort),
            )
        };
        let effects = Effects {
            start: &start,
            live: &live,
            clone: &clone,
            panel: &panel,
        };
        review_first_at(args, Some(&references("../../..")), &effects)
    }

    /// Run the job `name` by its command's words, and leave the files a job
    /// leaves: one that was cut off has no result.
    fn run_job(&self, dir: &Path, name: &str, words: &[String]) {
        assert!(words[0].ends_with("/scripts/larch.sh"), "{words:?}");
        assert_eq!(words[1], "implement-epic");
        self.jobs.started.borrow_mut().push(name.to_owned());
        self.jobs.calls.set(0);
        let jobs = dir.join("bgjob");
        fs::create_dir_all(&jobs).expect("bgjob");
        fs::write(jobs.join(format!("{name}.stdout.log")), "").expect("log");
        if self.jobs.cut.get() == Some(Cut::AtOnce) {
            self.jobs.cut.set(None);
            return;
        }
        let words: Vec<&str> = words[2..].iter().map(String::as_str).collect();
        match catch_unwind(AssertUnwindSafe(|| self.verb(&words))) {
            Ok(done) => {
                let text = done.lines.join("\n") + "\n";
                fs::write(jobs.join(format!("{name}.stdout.log")), text).expect("log");
                let result = format!("BGJOB_RC={}\n", done.code);
                fs::write(jobs.join(format!("{name}.result.env")), result).expect("result");
            }
            Err(cut) if cut.downcast_ref::<&str>() == Some(&CUT) => {}
            Err(failure) => resume_unwind(failure),
        }
    }

    /// One reviewer's call within the job, cut off as `jobs.cut` says.
    fn job_call(&self, call: &ReviewCliArgs) -> Verb {
        let number = self.jobs.calls.get() + 1;
        self.jobs.calls.set(number);
        let cli = call.cli.clone().expect("cli");
        let cut = self.jobs.cut.get().filter(|cut| {
            matches!(cut, Cut::Before(at) | Cut::During(at) | Cut::Unposted(at)
                | Cut::ReplyLost(at) | Cut::Usage(at) | Cut::After(at) if *at == number)
        });
        let Some(cut) = cut else {
            return self.review_cli(call);
        };
        self.jobs.cut.set(None);
        let answer = format!("findings-1-{cli}.md");
        match cut {
            Cut::Before(_) => cut_off(),
            Cut::During(_) => {
                let kept = self.bin.join("kept");
                fs::write(self.bin.join("keep"), "").expect("keep");
                self.review_cli(call)?;
                // What the process would have done after its CLI never was.
                restore(&kept, &self.dir);
                let attempt = call.attempt.as_deref().expect("attempt");
                let after = [
                    answer,
                    format!("session-{cli}.md"),
                    format!("usage-review-1-{cli}-{attempt}-"),
                    format!("inputs-1-{cli}-{cli}-{attempt}-"),
                ];
                let mut state = self.world.forge.state();
                let comments = &mut state.changes.get_mut(&self.pr).expect("pr").comments;
                comments.retain(|comment| !after.iter().any(|name| comment.body.contains(name)));
                drop(state);
                cut_off();
            }
            Cut::Unposted(_) | Cut::ReplyLost(_) => {
                self.at_post(self.dir.join(answer), cut);
                self.review_cli(call)
            }
            Cut::Usage(_) => {
                self.review_cli(call)?;
                let usage = self.read("cli-usage.tsv");
                let (before, row) = usage.trim_end().rsplit_once('\n').expect("a row");
                self.write("cli-usage.tsv", &format!("{before}\n"));
                let record = format!("ended\n{row}\nassignment 0123456789ab\n");
                self.write(".cli-call-9-1-1", &record);
                cut_off();
            }
            Cut::AtOnce | Cut::After(_) => {
                self.review_cli(call)?;
                cut_off();
            }
        }
    }

    /// Have the first comment posted once `answer` is written cut as `cut`.
    fn at_post(&self, answer: PathBuf, cut: Cut) {
        fn arm(forge: &Arc<FakeRunForge>, answer: PathBuf, cut: Cut) {
            let again = Arc::clone(forge);
            let hook = move || {
                if !answer.exists() {
                    arm(&again, answer, cut);
                } else if matches!(cut, Cut::ReplyLost(_)) {
                    again.state().landed_refusals = 1;
                } else {
                    cut_off();
                }
            };
            let hook = CallHook(Box::new(hook));
            let mut state = forge.state();
            state.before.insert("post_comment".to_owned(), hook);
        }
        arm(&self.world.forge, answer, cut);
    }

    /// Fakes that write each call down in `calls`, keep the step directory
    /// once `keep` is there, and fail as often as `<name>.fails` has lines.
    /// Codex's one claim is retained and Sonnet's discarded; Opus reviews
    /// with nothing found.
    fn counting_clis(&self, head: &str) {
        let answer = |text: &str| {
            format!("<<<IMPLEMENT-EPIC-ANSWER\nheads: {head}\n{text}\nIMPLEMENT-EPIC-ANSWER>>>")
        };
        let claude = |text: &str| {
            serde_json::json!({"type": "result", "subtype": "success", "is_error": false,
                "result": text, "session_id": super::CHAT,
                "usage": {"input_tokens": 1_000, "output_tokens": 100}})
            .to_string()
        };
        let clean = "result: none\nfindings: 0";
        for (name, text) in [
            (
                "codex",
                answer(
                    "## 1. blocking: X loses its last line\nx.txt:1\nblocking: 1   not blocking: 0",
                ),
            ),
            (
                "sonnet",
                claude(&answer("## 1. a wish\ny.txt:2\nfindings: 1")),
            ),
            ("opus", claude(&answer(clean))),
            ("judge1", claude("B001 | KEEP | harm | x.txt:1")),
            (
                "judge2",
                claude("B001 | KEEP | harm | x.txt:1\nB002 | DISCARD | minor | y.txt:2"),
            ),
            ("judge3", claude("B001 | DISCARD | minor | y.txt:2")),
        ] {
            fs::write(self.bin.join(format!("{name}.says")), text).expect(name);
        }
        let common = format!(
            "cd '{bin}' || exit 9\ncat > \"stdin.$$\"\n\
             brief=$(sed -n 's/^Read \\(.*\\) first, and do.*/\\1/p' \"stdin.$$\")\n\
             [ -z \"$brief\" ] || cat \"$brief\" > \"stdin.$$\"\n\
             begin() {{\n echo \"$1\" >> calls\n\
             [ -e keep ] && rm keep && mkdir kept && (cd '{dir}' && for f in * .[!.]*; do [ \"$f\" = clones ] || [ ! -e \"$f\" ] || cp -R \"$f\" '{bin}/kept/'; done)\n\
             if [ -s \"$1.fails\" ]; then sed -i.old 1d \"$1.fails\"; echo down >&2; exit 1; fi\n}}\n",
            bin = self.bin.display(),
            dir = self.dir.display()
        );
        let codex = format!(
            "#!/bin/sh\nwhile [ $# -gt 0 ]; do [ \"$1\" = --output-last-message ] && out=\"$2\"; shift; done\n{common}begin codex\ncp codex.says \"$out\"\n\
             echo '{{\"type\":\"thread.started\",\"thread_id\":\"{}\"}}'\n\
             echo '{{\"type\":\"turn.completed\",\"usage\":{{\"input_tokens\":10,\"cached_input_tokens\":4,\"output_tokens\":3}}}}'\n",
            super::THREAD
        );
        let claude = format!(
            "#!/bin/sh\nmodel=\"$*\"\n{common}case \"$model\" in\n*claude-opus-*)\n\
             if grep -q B002 \"stdin.$$\"; then begin judge; cat judge2.says\n\
             elif grep -q B001 \"stdin.$$\"; then begin judge; if grep -q 'a wish' \"stdin.$$\"; then cat judge3.says; else cat judge1.says; fi\n\
             else begin opus; cat opus.says; fi ;;\n*) begin sonnet; cat sonnet.says ;;\nesac\n"
        );
        for (name, script) in [("codex", codex), ("claude", claude)] {
            let path = self.bin.join(name);
            fs::write(&path, script).expect(name);
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod");
        }
    }

    /// How often each CLI ran, in the order `codex sonnet opus judge`.
    fn cli_calls(&self) -> [usize; 4] {
        let calls = fs::read_to_string(self.bin.join("calls")).unwrap_or_default();
        ["codex", "sonnet", "opus", "judge"]
            .map(|name| calls.lines().filter(|line| *line == name).count())
    }

    fn fails(&self, name: &str, times: usize) {
        fs::write(self.bin.join(format!("{name}.fails")), "x\n".repeat(times)).expect(name);
    }

    fn first(&self, rest: &[&str]) -> Outcome {
        let mut argv = vec!["review-first", "--run", &self.run, "--step", "s1"];
        argv.extend_from_slice(rest);
        self.verb(&argv)
    }

    /// Why `review-first` with `rest` is refused.
    fn refused(&self, rest: &[&str]) -> String {
        let done = catch_unwind(AssertUnwindSafe(|| self.first(rest).lines));
        let why = done.expect_err("a refusal");
        why.downcast_ref::<String>().expect("why").clone()
    }

    /// The outcomes, as `<reviewer> <word> <calls>`, each successful one's
    /// answer and clone being there.
    fn outcomes(&self, done: &Outcome) -> Vec<String> {
        done.lines
            .iter()
            .filter_map(|line| line.strip_prefix("outcome "))
            .map(|line| {
                let parts: Vec<&str> = line.split('\t').collect();
                let [name, word, file, calls, clone] = parts[..] else {
                    panic!("{line}");
                };
                if word == "answered" {
                    assert!(self.dir.join(file).is_file(), "{line}");
                    git(Path::new(clone), &["rev-parse", "HEAD"]);
                }
                format!("{name} {word} {calls}")
            })
            .collect()
    }

    fn review_lines(&self) -> Vec<String> {
        self.read("log.md")
            .lines()
            .filter_map(|line| line.split_once(" review: "))
            .map(|(_, text)| text.to_owned())
            .collect()
    }

    /// The usage rows of the round's review calls.
    fn review_rows(&self) -> usize {
        let usage = self.read("cli-usage.tsv");
        usage
            .lines()
            .filter(|row| row.contains("\treview\t"))
            .count()
    }
}

/// An owner whose PR waits for its first review, by the counting fakes.
fn ready(kind: ForgeKind) -> Owner {
    let owner = Owner::new(kind);
    let (_, head) = implement(&owner);
    owner.counting_clis(&head);
    owner
}

/// The start's one action, and then the outcome.
fn to_the_end(owner: &Owner) -> Outcome {
    let started = owner.first(&["--prs", &owner.pr]);
    assert_eq!(started.code, 0, "{:?}", started.lines);
    assert!(last(&started.lines).starts_with("wait first-1-1\twait --run "));
    owner.first(&[])
}

const KEPT: [&str; 1] = ["## codex-1: blocking: X loses its last line"];

fn kept(done: &Outcome) -> Vec<&str> {
    done.lines
        .iter()
        .map(String::as_str)
        .filter(|line| line.starts_with("## "))
        .collect()
}

/// Acceptances 1 and 2: one entry, one wait and one collection; the retained
/// claim alone is left; and the same call again gives the same and logs
/// nothing more.
fn one_entry_collects_the_panel(kind: ForgeKind) {
    let owner = ready(kind);
    let done = to_the_end(&owner);
    assert_eq!(done.code, 0, "{:?}", done.lines);
    assert_eq!(last(&done.lines), "answered 1 ran codex,sonnet failed -");
    assert_eq!(
        owner.outcomes(&done),
        ["codex answered calls 1", "sonnet answered calls 1"]
    );
    assert_eq!(kept(&done), KEPT);
    let again = owner.first(&[]);
    assert_eq!((again.lines, again.code), (done.lines, done.code));
    assert_eq!(owner.cli_calls(), [1, 1, 0, 1]);
    assert_eq!(owner.review_lines(), ["1 ran codex,sonnet failed -"]);
    assert_eq!(owner.jobs.started.borrow().len(), 1);
    // A job under way is all there is to wait for.
    owner.jobs.live.borrow_mut().push("first-1-1".to_owned());
    let waiting = owner.first(&[]);
    assert!(last(&waiting.lines).starts_with("wait first-1-1\twait --run "));
    assert_eq!(owner.jobs.started.borrow().len(), 1);
}

/// Acceptance 2: how often each reviewer fails, and what the round came to.
fn failures_are_retried_then_stood_in_for(kind: ForgeKind) {
    for (fails, calls, outcomes, log, code) in [
        (
            [1, 0, 0],
            [2, 1, 0, 1],
            &["codex answered calls 2", "sonnet answered calls 1"][..],
            "1 ran codex,sonnet failed -",
            0,
        ),
        (
            [0, 2, 0],
            [1, 2, 0, 1],
            &["codex answered calls 1", "sonnet failed calls 2"],
            "1 ran codex failed sonnet",
            0,
        ),
        (
            [2, 2, 0],
            [2, 2, 1, 0],
            &[
                "opus answered calls 1",
                "codex failed calls 2",
                "sonnet failed calls 2",
            ],
            "1 ran opus for codex,opus for sonnet failed codex,sonnet",
            0,
        ),
        (
            [2, 2, 2],
            [2, 2, 2, 0],
            &[
                "codex failed calls 2",
                "sonnet failed calls 2",
                "opus failed calls 2",
            ],
            "1 ran - failed codex,sonnet,opus",
            2,
        ),
    ] {
        let owner = ready(kind);
        for (name, times) in ["codex", "sonnet", "opus"].into_iter().zip(fails) {
            owner.fails(name, times);
        }
        let done = to_the_end(&owner);
        let printed = owner.read("bgjob/first-1-1.stdout.log");
        assert_eq!(done.code, code, "{printed}");
        assert_eq!(owner.outcomes(&done), outcomes, "{:?}", done.lines);
        assert_eq!(owner.cli_calls(), calls, "{fails:?}");
        assert_eq!(owner.review_rows(), calls[..3].iter().sum::<usize>());
        assert_eq!(owner.review_lines(), [log]);
        // Nothing is called again, whatever the round came to.
        let again = owner.first(&[]);
        assert_eq!((again.lines, again.code), (done.lines, done.code));
        assert_eq!(owner.cli_calls(), calls, "{fails:?}");
        assert_eq!(owner.review_lines(), [log]);
    }
}

/// How many comments on the PR hold `name`'s text.
fn posted(owner: &Owner, name: &str) -> usize {
    let text = owner.read(name);
    let comments = owner.world.forge.state().changes[&owner.pr]
        .comments
        .clone();
    comments
        .iter()
        .filter(|comment| comment.body.contains(text.trim_end()))
        .count()
}

/// Acceptance 3: a post whose reply was lost is found on the PR, and the job
/// goes on to its end.
fn a_lost_reply_is_no_second_post(kind: ForgeKind) {
    for number in [1, 2] {
        let owner = ready(kind);
        owner.jobs.cut.set(Some(Cut::ReplyLost(number)));
        let done = to_the_end(&owner);
        assert_eq!(done.code, 0, "{:?}", done.lines);
        assert_eq!(owner.cli_calls(), [1, 1, 0, 1]);
        for name in ["findings-1-codex.md", "findings-1-sonnet.md"] {
            assert_eq!(posted(&owner, name), 1, "{name}");
        }
    }
}

/// Acceptance 3: a job killed at the very post of an answer's evidence can't
/// know whether it landed. The round is held for the operator's answer, and
/// no CLI and no post is made again.
fn a_post_nobody_knows_of_is_held(kind: ForgeKind) {
    let owner = ready(kind);
    owner.jobs.cut.set(Some(Cut::Unposted(2)));
    owner.first(&["--prs", &owner.pr]);
    for _ in 0..2 {
        let why = owner.refused(&[]);
        assert!(why.contains("pending inputs-1-sonnet-"), "{why}");
    }
    assert_eq!(owner.cli_calls(), [1, 1, 0, 0]);
    assert_eq!(owner.jobs.started.borrow().len(), 1);
}

/// Acceptance 3: a job cut off anywhere but at a post or in a CLI's own run goes on in
/// another, and no CLI runs twice.
fn a_cut_job_goes_on_with_no_second_call(kind: ForgeKind) {
    for cut in [
        Cut::AtOnce,
        Cut::Before(1),
        Cut::Usage(1),
        Cut::After(1),
        Cut::Before(2),
        Cut::Usage(2),
        Cut::After(2),
    ] {
        let owner = ready(kind);
        owner.jobs.cut.set(Some(cut));
        let ended = to_the_end(&owner);
        // The ended job's lines, once, with the way on.
        assert_ne!(ended.code, 0, "{cut:?}: {:?}", ended.lines);
        assert!(last(&ended.lines).starts_with("again: "), "{cut:?}");
        let started = owner.first(&[]);
        assert!(
            last(&started.lines).starts_with("wait first-1-2\t"),
            "{cut:?}: {:?}",
            started.lines
        );
        let done = owner.first(&[]);
        assert_eq!(done.code, 0, "{cut:?}: {:?}", done.lines);
        assert_eq!(
            owner.outcomes(&done),
            ["codex answered calls 1", "sonnet answered calls 1"],
            "{cut:?}"
        );
        assert_eq!(kept(&done), KEPT, "{cut:?}");
        assert_eq!(owner.cli_calls(), [1, 1, 0, 1], "{cut:?}");
        assert_eq!(owner.review_rows(), 2, "{cut:?}");
        assert_eq!(owner.review_lines().len(), 1, "{cut:?}");
        for name in ["findings-1-codex.md", "findings-1-sonnet.md"] {
            assert_eq!(posted(&owner, name), 1, "{cut:?}: {name}");
        }
    }
}

/// Acceptance 3: a call whose process ended with no word is held, the other
/// reviewer's goes on, and only `--spent` lets the reviewer be called again,
/// for its one retry.
fn an_uncertain_call_is_never_made_again_by_itself(kind: ForgeKind) {
    let owner = ready(kind);
    let why = "codex has no uncertain call in round 1";
    owner.jobs.cut.set(Some(Cut::During(1)));
    to_the_end(&owner);
    assert_eq!(owner.cli_calls(), [1, 0, 0, 0]);
    // Sonnet's part goes on.
    assert!(last(&owner.first(&[]).lines).starts_with("wait first-1-2\t"));
    assert_eq!(owner.cli_calls(), [1, 1, 0, 0]);
    let told = owner.first(&[]);
    assert_eq!(told.code, 7, "{:?}", told.lines);
    let uncertain = |done: &Outcome| {
        done.lines
            .iter()
            .any(|line| line.starts_with("uncertain codex attempt 1 of "))
    };
    assert!(uncertain(&told), "{:?}", told.lines);
    for _ in 0..2 {
        let held = owner.first(&[]);
        assert_eq!(held.code, 7, "{:?}", held.lines);
        assert!(uncertain(&held), "{:?}", held.lines);
    }
    assert_eq!(owner.jobs.started.borrow().len(), 2);
    assert_eq!(owner.review_lines(), [] as [String; 0]);
    let spent = owner.first(&["--spent", "codex"]);
    assert_eq!(spent.code, 0, "{:?}", spent.lines);
    let done = owner.first(&[]);
    assert_eq!(done.code, 0, "{:?}", done.lines);
    assert_eq!(
        owner.outcomes(&done),
        ["codex answered calls 2", "sonnet answered calls 1"]
    );
    assert_eq!(owner.cli_calls(), [2, 1, 0, 1]);
    assert_eq!(owner.review_lines(), ["1 ran codex,sonnet failed -"]);
    // The first attempt's answer, come late, takes nothing's place.
    let answer = owner.read("findings-1-codex.md");
    fs::write(owner.bin.join("codex.says"), "late").expect("late");
    late_answer(&owner, &done);
    assert_eq!(owner.read("findings-1-codex.md"), answer);
    let again = owner.first(&[]);
    assert_eq!((again.lines, again.code), (done.lines, done.code));
    assert_eq!(owner.cli_calls(), [2, 1, 0, 1]);
    // With no such call the word is refused, before any call.
    let other = ready(kind);
    let refused = other.refused(&["--prs", &other.pr, "--spent", "codex"]);
    assert!(refused.contains(why), "{refused}");
    assert_eq!(other.cli_calls(), [0; 4]);
}

/// Codex's first attempt made again by itself, in the clone `done` names.
fn late_answer(owner: &Owner, done: &Outcome) {
    let outcome = done
        .lines
        .iter()
        .find(|line| line.starts_with("outcome codex\t"));
    let clone = outcome
        .and_then(|line| line.split('\t').nth(4))
        .expect("clone");
    let brief = owner.dir.join("brief-review-codex-1.md");
    let brief = brief.display().to_string();
    let late = owner.verb(&[
        "review-cli",
        "--run",
        &owner.run,
        "--step",
        "s1",
        "--cli",
        "codex",
        "--role",
        "review",
        "--round",
        "1",
        "--attempt",
        "1",
        "--brief",
        &brief,
        "--clone",
        clone,
        "--prs",
        &owner.pr,
        "--post",
        &owner.pr,
    ]);
    assert_eq!(late.code, 0, "{:?}", late.lines);
}

/// A call's word that its session takes another's place is noted in the
/// step's log as the call ends, and its lines stay as they were.
fn a_replaced_session_is_noted(kind: ForgeKind) {
    let owner = ready(kind);
    let line = "session session-codex-1.md b replaces a";
    let args = ReviewPanelArgs {
        run: PathBuf::from(&owner.run),
        step: "s1".to_owned(),
        role: "review".to_owned(),
        round: 1,
        prs: owner.pr.clone(),
        call: Vec::new(),
        findings: None,
        answers: None,
        before: None,
        paths: None,
    };
    let lines = vec![line.to_owned(), "wrote findings-1-codex.md".to_owned()];
    let ended = noticed(&args, Ok(Outcome::ok(lines.clone()))).expect("noticed");
    assert_eq!((ended.lines, ended.code), (lines, 0));
    let log = owner.read("log.md");
    assert_eq!(log.matches(&format!(" note: {line}\n")).count(), 1, "{log}");
}

/// An uncertain retry that the owner counts leaves the reviewer out.
fn a_spent_retry_leaves_the_reviewer_out(kind: ForgeKind) {
    let owner = ready(kind);
    owner.fails("codex", 1);
    owner.jobs.cut.set(Some(Cut::During(2)));
    to_the_end(&owner);
    owner.first(&[]);
    assert_eq!(owner.first(&[]).code, 7);
    owner.first(&["--spent", "codex"]);
    let done = owner.first(&[]);
    assert_eq!(done.code, 0, "{:?}", done.lines);
    assert_eq!(
        owner.outcomes(&done),
        ["sonnet answered calls 1", "codex failed calls 2"]
    );
    assert_eq!(owner.cli_calls(), [2, 1, 0, 1]);
}

/// Acceptance 4: an earlier larch's review, whose record names no panel, with
/// Codex's answer there: Sonnet alone is called.
fn an_older_review_asks_only_who_is_left(kind: ForgeKind) {
    let owner = ready(kind);
    owner.jobs.cut.set(Some(Cut::After(1)));
    to_the_end(&owner);
    let named = "panel: codex,sonnet\n";
    let record = owner.read("inputs-1.md");
    assert!(record.contains(named), "{record}");
    owner.write("inputs-1.md", &record.replace(named, "panel: -\n"));
    let mut state = owner.world.forge.state();
    for comment in &mut state.changes.get_mut(&owner.pr).expect("pr").comments {
        comment.body = comment.body.replace(named, "panel: -\n");
    }
    drop(state);
    let answer = owner.read("findings-1-codex.md");
    assert!(last(&owner.first(&[]).lines).starts_with("wait first-1-2\t"));
    let done = owner.first(&[]);
    assert_eq!(done.code, 0, "{:?}", done.lines);
    assert_eq!(last(&done.lines), "answered 1 ran codex,sonnet failed -");
    assert_eq!(owner.cli_calls(), [1, 1, 0, 1]);
    assert_eq!(owner.read("findings-1-codex.md"), answer);
}

/// A clone that can't be made ends the job with its reason and no call.
fn a_failed_clone_spends_no_call(kind: ForgeKind) {
    let owner = ready(kind);
    let project = super::names(kind).app;
    let url = |url: String| {
        let mut state = owner.world.forge.state();
        let settings = state.settings.get_mut(project).expect("project");
        let had = std::mem::replace(&mut settings.clone_url, url);
        drop(state);
        had
    };
    let served = url("/nowhere.git".to_owned());
    let ended = to_the_end(&owner);
    assert_eq!(ended.code, 1, "{:?}", ended.lines);
    assert!(
        ended
            .lines
            .iter()
            .any(|line| line.starts_with("uncloned codex: ")),
        "{:?}",
        ended.lines
    );
    assert_eq!(owner.cli_calls(), [0; 4]);
    url(served);
    owner.first(&[]);
    assert_eq!(owner.first(&[]).code, 0);
    assert_eq!(owner.cli_calls(), [1, 1, 0, 1]);
}

/// Each case on both forges.
macro_rules! on_both {
    ($($github:ident $gitlab:ident $case:ident;)*) => {$(
        #[test]
        fn $github() {
            $case(ForgeKind::GitHub);
        }

        #[test]
        fn $gitlab() {
            $case(ForgeKind::GitLab);
        }
    )*};
}

on_both! {
    one_entry_on_github one_entry_on_gitlab one_entry_collects_the_panel;
    failures_on_github failures_on_gitlab failures_are_retried_then_stood_in_for;
    a_cut_job_on_github a_cut_job_on_gitlab a_cut_job_goes_on_with_no_second_call;
    a_lost_reply_on_github a_lost_reply_on_gitlab a_lost_reply_is_no_second_post;
    a_post_on_github a_post_on_gitlab a_post_nobody_knows_of_is_held;
    uncertain_on_github uncertain_on_gitlab an_uncertain_call_is_never_made_again_by_itself;
    a_replaced_session_on_github a_replaced_session_on_gitlab a_replaced_session_is_noted;
    a_spent_retry_on_github a_spent_retry_on_gitlab a_spent_retry_leaves_the_reviewer_out;
    an_older_review_on_github an_older_review_on_gitlab an_older_review_asks_only_who_is_left;
    a_failed_clone_on_github a_failed_clone_on_gitlab a_failed_clone_spends_no_call;
}
