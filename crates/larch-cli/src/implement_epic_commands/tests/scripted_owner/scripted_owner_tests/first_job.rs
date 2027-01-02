//! `review-first`'s job (#9799) on both fake forges, by the scripted owner's
//! own fake Codex and Claude. The job runs inline, as the command line that
//! `review-first` starts it with, and can be cut off at each point where a
//! killed process would leave the round.

use super::{
    Owner,
    clean_first::{Kept, keep, put_back},
    git, implement, last, references,
};
use crate::implement_epic_commands::{
    Outcome, ReviewCliArgs, ReviewFirstArgs, ReviewPanelArgs, SortFindingsArgs, Verb,
    review_cli::panel::{in_turn, noticed, review_panel_with},
    review_first::{
        dispatch::{Effects, LiveJob},
        review_first_at,
    },
    round_files::write_carried,
};
use larch_core::implement_epic::{
    forge::{Comment, FailureKind, ForgeKind},
    inputs, panel_sessions, rounds,
};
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
    /// With the call's answer saved, and nothing else said of its end.
    Answered(u32),
    /// With the call's end recorded and nothing of it posted yet.
    Saved(u32),
    /// With the call's usage row written and its ended-call file not.
    Unended(u32),
    /// While the judge's CLI runs, which nothing says the end of.
    Judge,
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
    live: RefCell<Vec<LiveJob>>,
    /// The job that is there once the next job of `review-first` started.
    beside: RefCell<Option<LiveJob>>,
}

/// The words a cut's unwinding carries: any other panic is a test's failure.
const CUT: &str = "the job is cut off";

pub(super) fn cut_off() -> ! {
    // No panic message: nothing went wrong.
    resume_unwind(Box::new(CUT));
}

/// Copy all of `from` but the clones into `to`, each file with its own time:
/// [`fs::copy`] keeps that on macOS and not on Linux, and the owner's brief is
/// told from what came after it by its time.
pub(super) fn copy(from: &Path, to: &Path) {
    fs::create_dir_all(to).expect("copy");
    for entry in fs::read_dir(from).expect("dir").flatten() {
        if entry.file_name() == "clones" {
            continue;
        }
        let target = to.join(entry.file_name());
        if entry.file_type().expect("type").is_dir() {
            copy(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), &target).expect("copy");
            let kept = entry.metadata().and_then(|from| from.modified());
            fs::File::open(target)
                .and_then(|file| file.set_modified(kept?))
                .expect("time");
        }
    }
}

/// Make `dir` what `copy` kept at `from`, its clones aside.
pub(super) fn restore(from: &Path, dir: &Path) {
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
        self.with_effects(|effects, root| review_first_at(args, Some(root), effects))
    }

    /// `run` with the job run inline and the panel by the fakes.
    pub(super) fn with_effects(&self, run: impl FnOnce(&Effects<'_>, &str) -> Verb) -> Verb {
        let start = |dir: &Path, name: &str, words: &[String], _: u32| {
            self.run_job(dir, name, words);
            Ok(format!("BGJOB_STATUS=STARTED\nBGJOB_STEP={name}\n"))
        };
        let live = |_: &Path| Ok(self.jobs.live.borrow().clone());
        let clone = |args: &_| crate::implement_epic_commands::clone::clone_verb(args);
        let panel = |args: &_, held: &[String]| {
            review_panel_with(
                args,
                Some(held),
                |args, dir, parts| {
                    in_turn(|call| noticed(args, self.job_call(call)), args, dir, parts)
                },
                |sort| self.job_sort(sort),
            )
        };
        let effects = Effects {
            start: &start,
            live: &live,
            clone: &clone,
            panel: &panel,
        };
        crate::implement_epic_commands::programs::with_test_programs(self.programs.clone(), || {
            run(&effects, &references("../../.."))
        })
    }

    /// Run the job `name` by its command's words, and leave the files a job
    /// leaves: one that was cut off has no result.
    fn run_job(&self, dir: &Path, name: &str, words: &[String]) {
        assert!(words[0].ends_with("/scripts/larch.sh"), "{words:?}");
        assert_eq!(words[1], "implement-epic");
        self.jobs.started.borrow_mut().push(name.to_owned());
        self.jobs.calls.set(0);
        self.jobs.live.borrow_mut().extend(self.jobs.beside.take());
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
            matches!(cut, Cut::Before(at) | Cut::During(at) | Cut::Answered(at)
                | Cut::Saved(at) | Cut::Unended(at) | Cut::Unposted(at)
                | Cut::ReplyLost(at) | Cut::Usage(at) | Cut::After(at) if *at == number)
        });
        let Some(cut) = cut else {
            return self.review_cli(call);
        };
        self.jobs.cut.set(None);
        let answer = format!("findings-1-{cli}.md");
        match cut {
            Cut::Before(_) => cut_off(),
            Cut::During(_) | Cut::Answered(_) => {
                let attempt = call.attempt.as_deref().expect("attempt");
                let session = format!("session-{cli}.md");
                let after = [
                    answer.clone(),
                    session.clone(),
                    format!("usage-review-1-{cli}-{attempt}-"),
                    format!("inputs-1-{cli}-{cli}-{attempt}-"),
                ];
                let saved = if matches!(cut, Cut::Answered(_)) {
                    vec![
                        panel_sessions::writer_file(&answer),
                        session,
                        answer.clone(),
                    ]
                } else {
                    Vec::new()
                };
                self.cut_during(&after, &saved, || self.review_cli(call))
            }
            Cut::Saved(_) => {
                self.at_call("comments", self.dir.join(answer), 0, || cut_off());
                self.review_cli(call)
            }
            Cut::Unended(_) => {
                self.review_cli(call)?;
                let ended = format!("inputs-1-{cli}-{cli}-1-");
                for dir in [self.dir.clone(), self.dir.join("posting")] {
                    for entry in fs::read_dir(dir).expect("dir").flatten() {
                        if entry.file_name().to_string_lossy().starts_with(&ended) {
                            let path = entry.path();
                            let _ = fs::remove_file(&path).or_else(|_| fs::remove_dir_all(&path));
                        }
                    }
                }
                self.forget(&[ended]);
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
            Cut::AtOnce | Cut::Judge | Cut::After(_) => {
                self.review_cli(call)?;
                cut_off();
            }
        }
    }

    /// The judge's calls within the job, cut off as `jobs.cut` says.
    fn job_sort(&self, sort: &SortFindingsArgs) -> Verb {
        if self.jobs.cut.get() != Some(Cut::Judge) {
            return self.sorted(sort);
        }
        self.jobs.cut.set(None);
        self.cut_during(&["sort-1".to_owned()], &[], || self.sorted(sort))
    }

    /// Make `call` and cut the job off as if it had been while the call's CLI
    /// ran: what the process did after it never was, but for the files `saved`,
    /// the last of them an answer whose post is owed. The comments that hold a
    /// name of `after` are the call's.
    fn cut_during(&self, after: &[String], saved: &[String], call: impl FnOnce() -> Verb) -> ! {
        let kept = self.bin.join("kept");
        let _ = fs::remove_dir_all(&kept);
        fs::write(self.bin.join("keep"), "").expect("keep");
        call().expect("the call");
        let texts: Vec<String> = saved.iter().map(|name| self.read(name)).collect();
        restore(&kept, &self.dir);
        for (name, text) in saved.iter().zip(&texts) {
            self.write(name, text);
        }
        if let Some(answer) = saved.last() {
            self.write(&format!("owed-{answer}"), &texts[0]);
        }
        self.forget(after);
        cut_off();
    }

    /// Take the comments that hold one of `names` from the PR.
    fn forget(&self, names: &[String]) {
        let mut state = self.world.forge.state();
        let comments = &mut state.changes.get_mut(&self.pr).expect("pr").comments;
        comments.retain(|comment| !names.iter().any(|name| comment.body.contains(name)));
        drop(state);
    }

    /// Have the first comment posted once `answer` is written cut as `cut`.
    fn at_post(&self, answer: PathBuf, cut: Cut) {
        let forge = Arc::clone(&self.world.forge);
        self.at_call("post_comment", answer, 0, move || {
            if matches!(cut, Cut::ReplyLost(_)) {
                forge.state().landed_refusals = 1;
            } else {
                cut_off();
            }
        });
    }

    /// Do `act` before the forge's `operation` that comes `skip` calls after
    /// the first one with the file `there` written.
    pub(super) fn at_call(
        &self,
        operation: &'static str,
        there: PathBuf,
        skip: u32,
        act: impl FnOnce() + Send + 'static,
    ) {
        fn arm(
            forge: &Arc<FakeRunForge>,
            operation: &'static str,
            (there, skip): (PathBuf, u32),
            act: Box<dyn FnOnce() + Send>,
        ) {
            let again = Arc::clone(forge);
            let hook = move || {
                if !there.exists() {
                    arm(&again, operation, (there, skip), act);
                } else if skip > 0 {
                    arm(&again, operation, (there, skip - 1), act);
                } else {
                    act();
                }
            };
            let hook = CallHook(Box::new(hook));
            forge.state().before.insert(operation.to_owned(), hook);
        }
        arm(&self.world.forge, operation, (there, skip), Box::new(act));
    }

    /// Change the round's record here and on the PR as `pairs` say, as an
    /// earlier larch wrote it.
    fn older_record(&self, pairs: &[(&str, &str)]) {
        let change = |text: &str| {
            pairs
                .iter()
                .fold(text.to_owned(), |text, (new, old)| text.replace(new, old))
        };
        let record = self.read("inputs-1.md");
        for (new, _) in pairs {
            assert!(record.contains(new), "{record}");
        }
        self.write("inputs-1.md", &change(&record));
        let mut state = self.world.forge.state();
        for comment in &mut state.changes.get_mut(&self.pr).expect("pr").comments {
            comment.body = change(&comment.body);
        }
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
        if !self.real {
            super::programs::counting(&self.programs, &self.bin, &self.dir);
            return;
        }
        let common = format!(
            "cd '{bin}' || exit 9\ncat > \"stdin.$$\"\n\
             brief=$(sed -n 's/^Read \\(.*\\) first, and do.*/\\1/p' \"stdin.$$\")\n\
             [ -z \"$brief\" ] || cat \"$brief\" > \"stdin.$$\"\n\
             begin() {{\n echo \"$1\" >> calls\n\
             if [ -s \"$1.fails\" ]; then sed -i.old 1d \"$1.fails\"; echo down >&2; exit 1; fi\n}}\n",
            bin = self.bin.display(),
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
            larch_test_support::write_program(&path, &script);
        }
    }

    /// How often each CLI ran, in the order `codex sonnet opus judge`.
    pub(super) fn cli_calls(&self) -> [usize; 4] {
        let calls = fs::read_to_string(self.bin.join("calls")).unwrap_or_default();
        ["codex", "sonnet", "opus", "judge"]
            .map(|name| calls.lines().filter(|line| *line == name).count())
    }

    pub(super) fn fails(&self, name: &str, times: usize) {
        fs::write(self.bin.join(format!("{name}.fails")), "x\n".repeat(times)).expect(name);
    }

    /// The next review's reviewer call `number` is cut off at the post of its
    /// answer, which nobody knows the end of.
    pub(super) fn unposted(&self, number: u32) {
        self.jobs.cut.set(Some(Cut::Unposted(number)));
    }

    /// The next review's reviewer call `number` is cut off while its CLI runs.
    pub(super) fn cut_during_call(&self, number: u32) {
        self.jobs.cut.set(Some(Cut::During(number)));
    }

    /// The next review is cut off while its judge's CLI runs.
    pub(super) fn cut_during_judge(&self) {
        self.jobs.cut.set(Some(Cut::Judge));
    }

    pub(super) fn first(&self, rest: &[&str]) -> Outcome {
        let mut argv = vec!["review-first", "--run", &self.run, "--step", "s1"];
        argv.extend_from_slice(rest);
        self.verb(&argv)
    }

    /// Why `review-first` with `rest` is refused.
    pub(super) fn refused(&self, rest: &[&str]) -> String {
        let done = catch_unwind(AssertUnwindSafe(|| self.first(rest).lines));
        let why = done.expect_err("a refusal");
        why.downcast_ref::<String>().expect("why").clone()
    }

    /// The outcomes, as `<reviewer> <word> <calls>`, each successful one's
    /// answer and clone being there.
    pub(super) fn outcomes(&self, done: &Outcome) -> Vec<String> {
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

    pub(super) fn review_lines(&self) -> Vec<String> {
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

    /// The records here that Codex's first call of the round ended.
    fn first_calls_records(&self) -> Vec<String> {
        fs::read_dir(&self.dir)
            .expect("dir")
            .flatten()
            .map(|entry| entry.file_name().into_string().expect("name"))
            .filter(|name| name.starts_with("inputs-1-codex-codex-1-"))
            .collect()
    }

    /// Put Codex's one call of the round at an earlier time, in its usage row
    /// and its ended-call file, the two that name it, before anything posts
    /// them: records give a call's start in whole seconds, and the next call's
    /// is to be a later one. The new name of the file.
    fn first_call_was_earlier(&self) -> String {
        const THEN: &str = "2026-01-02T00:00:00Z";
        let mut ended = self.first_calls_records();
        let name = ended.pop().expect("the ended call");
        assert!(ended.is_empty(), "{ended:?}");
        let now = self.read(&name);
        let of = |key: &str| {
            let mut lines = now.lines();
            lines
                .find_map(|line| line.strip_prefix(key))
                .expect("a time")
                .to_owned()
        };
        let (start, end) = (of("start: "), of("end: "));
        let record = self.read("inputs-1.md");
        let ended = |start: &str, end: &str| {
            inputs::ended_call(&record, (1, "codex"), ("codex", 1), (start, end), "ok")
        };
        assert_eq!(ended(&start, &end), (name.clone(), now));
        let (file, text) = ended(THEN, THEN);
        fs::remove_file(self.dir.join(name)).expect("the ended call");
        self.write(&file, &text);
        let usage = self.read("cli-usage.tsv");
        let times = format!("\t{start}\t{end}\t");
        assert_eq!(usage.matches(&times).count(), 1, "{usage}");
        let (before, after) = usage.split_once(&times).expect("its row");
        // The field before the times is the seconds between them.
        let (before, _) = before.rsplit_once('\t').expect("its seconds");
        let earlier = format!("{before}\t0\t{THEN}\t{THEN}\t{after}");
        self.write("cli-usage.tsv", &earlier);
        file
    }
}

/// An owner whose PR waits for its first review, by the counting fakes.
pub(super) fn ready(kind: ForgeKind) -> Owner {
    ready_by(Owner::new(kind))
}

/// [`ready`] with `owner`, which nothing was done with.
pub(super) fn ready_by(owner: Owner) -> Owner {
    let (_, head) = implement(&owner);
    owner.counting_clis(&head);
    owner
}

/// The start's one action, and then the outcome.
pub(super) fn to_the_end(owner: &Owner) -> Outcome {
    start(owner);
    owner.first(&[])
}

/// The start's one action.
fn start(owner: &Owner) {
    let started = owner.first(&["--prs", &owner.pr]);
    assert_eq!(started.code, 0, "{:?}", started.lines);
    assert!(last(&started.lines).starts_with("wait first-1-1\twait --run "));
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
    let own = live_job("first-1-1", "review-first");
    owner.jobs.live.borrow_mut().push(own);
    let waiting = owner.first(&[]);
    assert!(last(&waiting.lines).starts_with("wait first-1-1\twait --run "));
    assert_eq!(owner.jobs.started.borrow().len(), 1);
}

/// How often Codex, Sonnet and Opus fail, and what the round comes to: the
/// calls of each and of the judge, the outcomes, the log's line and the code.
pub(super) type Failing = (
    [usize; 3],
    [usize; 4],
    &'static [&'static str],
    &'static str,
    u8,
);

/// Codex fails once and answers its second call.
pub(super) const RETRIED: Failing = (
    [1, 0, 0],
    [2, 1, 0, 1],
    &["codex answered calls 2", "sonnet answered calls 1"],
    "1 ran codex,sonnet failed -",
    0,
);

/// Acceptance 2: how often each reviewer fails, and what the round came to.
fn failures_are_retried_then_stood_in_for(kind: ForgeKind) {
    // `with_real_programs` has the panel of [`RETRIED`].
    let panels: [Failing; 3] = [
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
    ];
    for failing in panels {
        a_failing_panel(&ready(kind), failing);
    }
}

pub(super) fn a_failing_panel(owner: &Owner, (fails, calls, outcomes, log, code): Failing) {
    for (name, times) in ["codex", "sonnet", "opus"].into_iter().zip(fails) {
        owner.fails(name, times);
    }
    let done = to_the_end(owner);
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
    // Each job goes on where the last was cut off, and is cut off itself, with
    // so many CLIs of Codex and Sonnet started by then. A job's first call is
    // Codex's also when its answer is there.
    for cuts in [
        &[
            (Cut::AtOnce, [0, 0]),
            (Cut::Before(1), [0, 0]),
            (Cut::Usage(1), [1, 0]),
            (Cut::Before(2), [1, 0]),
            (Cut::Usage(2), [1, 1]),
        ][..],
        &[(Cut::After(1), [1, 0]), (Cut::After(2), [1, 1])],
    ] {
        let owner = ready(kind);
        owner.jobs.cut.set(Some(cuts[0].0));
        let mut done = to_the_end(&owner);
        for (number, (cut, [codex, sonnet])) in (2..).zip(cuts) {
            assert_eq!(owner.jobs.cut.get(), None, "{cut:?} was not reached");
            assert_eq!(owner.cli_calls(), [*codex, *sonnet, 0, 0], "{cut:?}");
            // The ended job's lines, once, with the way on.
            assert_ne!(done.code, 0, "{cut:?}: {:?}", done.lines);
            assert!(last(&done.lines).starts_with("again: "), "{cut:?}");
            let next = cuts.get(number - 1).map(|(cut, _)| *cut);
            owner.jobs.cut.set(next);
            let started = owner.first(&[]);
            assert!(
                last(&started.lines).starts_with(&format!("wait first-1-{number}\t")),
                "{cut:?}: {:?}",
                started.lines
            );
            done = owner.first(&[]);
        }
        assert_eq!(done.code, 0, "{cuts:?}: {:?}", done.lines);
        assert_eq!(
            owner.outcomes(&done),
            ["codex answered calls 1", "sonnet answered calls 1"],
            "{cuts:?}"
        );
        assert_eq!(kept(&done), KEPT, "{cuts:?}");
        assert_eq!(owner.cli_calls(), [1, 1, 0, 1], "{cuts:?}");
        assert_eq!(owner.review_rows(), 2, "{cuts:?}");
        assert_eq!(owner.review_lines().len(), 1, "{cuts:?}");
        for name in ["findings-1-codex.md", "findings-1-sonnet.md"] {
            assert_eq!(posted(&owner, name), 1, "{cuts:?}: {name}");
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
        spent: Vec::new(),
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
    owner.older_record(&[NO_PANEL]);
    let answer = owner.read("findings-1-codex.md");
    assert!(last(&owner.first(&[]).lines).starts_with("wait first-1-2\t"));
    let done = owner.first(&[]);
    assert_eq!(done.code, 0, "{:?}", done.lines);
    assert_eq!(last(&done.lines), "answered 1 ran codex,sonnet failed -");
    assert_eq!(owner.cli_calls(), [1, 1, 0, 1]);
    assert_eq!(owner.read("findings-1-codex.md"), answer);
}

/// An earlier larch's record, which names no panel.
const NO_PANEL: (&str, &str) = ("panel: codex,sonnet\n", "panel: -\n");

/// #9799: with no panel in the log either, the files that are there make none:
/// nothing is collected or called until one is recorded.
fn a_round_with_no_panel_anywhere_asks_for_one(kind: ForgeKind) {
    let owner = ready(kind);
    owner.jobs.cut.set(Some(Cut::After(1)));
    to_the_end(&owner);
    owner.older_record(&[NO_PANEL]);
    let log = owner.read("log.md");
    let (panel, rest): (Vec<&str>, Vec<&str>) = log
        .split_inclusive('\n')
        .partition(|line| line.contains("its review panel: "));
    assert_eq!(panel.len(), 1, "{log}");
    owner.write("log.md", &rest.concat());
    let record = owner.read("inputs-1.md");
    let (part, text) = inputs::assignment(&record, 1, "codex", &[]);
    owner.write(&part, &text);
    for _ in 0..2 {
        let why = owner.refused(&[]);
        assert!(why.contains("run `panel --step s1`"), "{why}");
    }
    assert_eq!(owner.cli_calls(), [1, 0, 0, 0]);
    assert_eq!(owner.jobs.started.borrow().len(), 1);
    assert_eq!(owner.review_lines(), [] as [String; 0]);
}

/// Acceptance 4: a record that asks for no sorting either gives every
/// reviewer's findings by their ids, and the judge is not called.
fn an_older_review_is_not_sorted(kind: ForgeKind) {
    let owner = ready(kind);
    owner.jobs.cut.set(Some(Cut::After(1)));
    to_the_end(&owner);
    let sorting = format!("{}\n", inputs::SORTING);
    owner.older_record(&[NO_PANEL, (&sorting, "")]);
    owner.first(&[]);
    let done = owner.first(&[]);
    assert_eq!(done.code, 0, "{:?}", done.lines);
    assert_eq!(last(&done.lines), "answered 1 ran codex,sonnet failed -");
    let all = [KEPT[0], "## sonnet-1: blocking: a wish"];
    assert_eq!(kept(&done), all);
    assert_eq!(owner.cli_calls(), [1, 1, 0, 0]);
    let again = owner.first(&[]);
    assert_eq!((again.lines, again.code), (done.lines, done.code));
}

/// Acceptance 3: a failed first attempt whose usage row alone was written is
/// the first attempt all the same.
fn a_failed_attempt_with_a_row_alone_is_not_made_again(kind: ForgeKind) {
    let owner = ready(kind);
    owner.fails("codex", 1);
    owner.jobs.cut.set(Some(Cut::Unended(1)));
    to_the_end(&owner);
    assert_eq!(owner.cli_calls(), [1, 0, 0, 0]);
    owner.first(&[]);
    let done = owner.first(&[]);
    assert_eq!(done.code, 0, "{:?}", done.lines);
    assert_eq!(
        owner.outcomes(&done),
        ["codex answered calls 2", "sonnet answered calls 1"]
    );
    assert_eq!(owner.cli_calls(), [2, 1, 0, 1]);
    let usage = owner.read("cli-usage.tsv");
    let attempts: Vec<&str> = usage
        .lines()
        .filter(|row| row.contains("\treview\t") && row.contains("\tcodex\t"))
        .filter_map(|row| row.split('\t').nth(4))
        .collect();
    assert_eq!(attempts, ["1", "2"], "{usage}");
}

fn live_job(name: &str, verb: &str) -> LiveJob {
    LiveJob {
        name: name.to_owned(),
        verb: Some(verb.to_owned()),
    }
}

/// Behaviors 3 and 7: a reviewer job of another name, alive before its first
/// record of a call, is waited for, and nothing starts beside it, whether or
/// not its name begins as those of `review-first`'s own do.
fn a_live_job_of_another_name_is_waited_for(kind: ForgeKind) {
    let owner = ready(kind);
    let others = [
        ("old-panel", "review-panel"),
        ("old-panel", "review-cli"),
        ("old-panel", "sort-findings"),
        ("first-review", "review-panel"),
    ];
    for (name, verb) in others {
        let live = |job| owner.jobs.live.borrow_mut().push(job);
        live(live_job("ci-1", "land"));
        live(live_job(name, verb));
        let waiting = owner.first(&["--prs", &owner.pr]);
        assert_eq!(waiting.code, 0, "{verb}: {:?}", waiting.lines);
        assert_eq!(waiting.lines.len(), 2, "{verb}: {:?}", waiting.lines);
        assert!(waiting.lines[1].starts_with(&format!("wait {name}\twait --run ")));
        assert!(owner.jobs.started.borrow().is_empty(), "{verb}");
        owner.jobs.live.borrow_mut().clear();
    }
    // One that started once the job had is seen before its first call.
    for (number, (name, verb)) in (1..).zip(others) {
        owner.jobs.beside.replace(Some(live_job(name, verb)));
        owner.first(&["--prs", &owner.pr]);
        assert_eq!(owner.jobs.started.borrow().len(), number, "{name} {verb}");
        let printed = owner.read(&format!("bgjob/first-1-{number}.stdout.log"));
        assert!(printed.contains(&format!("\nwait {name}\t")), "{printed}");
        assert_eq!(owner.cli_calls(), [0; 4], "{name} {verb}");
        assert!(last(&owner.first(&[]).lines).starts_with(&format!("wait {name}\t")));
        owner.jobs.live.borrow_mut().clear();
        assert_eq!(owner.first(&[]).code, 1, "{name} {verb}");
    }
    owner.first(&[]);
    assert_eq!(owner.first(&[]).code, 0);
    assert_eq!(owner.cli_calls(), [1, 1, 0, 1]);
}

/// Acceptance 3: while a lost call's row can't be put into the usage file,
/// or a call's record can't be read, nobody is called.
fn a_charge_that_is_not_recorded_holds_every_call(kind: ForgeKind) {
    let owner = ready(kind);
    owner.jobs.cut.set(Some(Cut::During(2)));
    to_the_end(&owner);
    assert_eq!(owner.cli_calls(), [1, 1, 0, 0]);
    let usage = owner.dir.join("cli-usage.tsv");
    let mode = |mode| fs::set_permissions(&usage, fs::Permissions::from_mode(mode)).expect("mode");
    // The row is lost again, and the file takes none.
    let row = owner.read("cli-usage.tsv");
    let (before, lost) = row.trim_end().rsplit_once('\n').expect("a row");
    owner.write("cli-usage.tsv", &format!("{before}\n"));
    let record = format!("open\n{lost}\nassignment 0123456789ab\n");
    owner.write(".cli-call-9-1-1", &record);
    mode(0o444);
    let held = |what: &str| {
        for spent in [&[][..], &["--spent", "sonnet"]] {
            let held = owner.first(spent);
            assert_eq!(held.code, 1, "{:?}", held.lines);
            let lines = held.lines.join("\n");
            assert!(lines.contains(what), "{lines}");
            assert!(last(&held.lines).starts_with("again: "), "{lines}");
        }
        assert_eq!(owner.cli_calls(), [1, 1, 0, 0]);
        assert_eq!(owner.jobs.started.borrow().len(), 1);
    };
    held("\nunsettled the usage of the call ");
    mode(0o644);
    owner.write(".cli-call-9-1-1", "no record\n");
    held("\nunsettled a call's record is unread: ");
    // The job itself calls nobody then either.
    let job = owner.first(&["--prs", &owner.pr, "--in-job"]);
    assert_eq!(job.code, 1, "{:?}", job.lines);
    assert_eq!(owner.cli_calls(), [1, 1, 0, 0]);
    owner.write(".cli-call-9-1-1", &record);
    assert_eq!(owner.first(&[]).code, 7);
    owner.first(&["--spent", "sonnet"]);
    let done = owner.first(&[]);
    assert_eq!(done.code, 0, "{:?}", done.lines);
    assert_eq!(owner.cli_calls(), [1, 2, 0, 1]);
}

/// Acceptance 3: a clean panel, each of whose files is on the PR, has no
/// outcome while the charge of its last call can't be put into the usage file:
/// neither the job nor the next call gives or logs one.
fn a_whole_panel_waits_for_its_last_charge(kind: ForgeKind) {
    let owner = clean_panel(kind);
    let usage = owner.dir.join("cli-usage.tsv");
    let shut = usage.clone();
    super::programs::at_start(&owner.programs, "claude", move || {
        fs::set_permissions(&shut, fs::Permissions::from_mode(0o444)).expect("mode");
    });
    let held = |lines: &[String]| {
        let text = lines.join("\n");
        assert!(
            text.contains("\nunsettled the usage of the call "),
            "{text}"
        );
        assert!(last(lines).starts_with("again: "), "{text}");
        assert!(!text.contains("\noutcome "), "{text}");
        assert_eq!(owner.review_lines(), [] as [String; 0]);
    };
    for _ in 0..2 {
        let ended = if owner.jobs.started.borrow().is_empty() {
            to_the_end(&owner)
        } else {
            owner.first(&[])
        };
        assert_eq!(ended.code, 1, "{:?}", ended.lines);
        held(&ended.lines);
    }
    let printed = owner.read("bgjob/first-1-1.stdout.log");
    held(&printed.lines().map(str::to_owned).collect::<Vec<_>>());
    assert_eq!(owner.read("bgjob/first-1-1.result.env"), "BGJOB_RC=1\n");
    // Both answers, which are of one text.
    assert_eq!(posted(&owner, "findings-1-sonnet.md"), 2);
    fs::set_permissions(&usage, fs::Permissions::from_mode(0o644)).expect("mode");
    let done = owner.first(&[]);
    assert_eq!(done.code, 0, "{:?}", done.lines);
    assert_eq!(
        owner.outcomes(&done),
        ["codex answered calls 1", "sonnet answered calls 1"]
    );
    assert_eq!(owner.review_rows(), 2);
    assert_eq!(owner.review_lines(), ["1 ran codex,sonnet failed -"]);
    assert_eq!(owner.cli_calls(), [1, 1, 0, 0]);
    assert_eq!(owner.jobs.started.borrow().len(), 1);
}

/// Acceptance 3: a clean panel whose last usage row was cut short while it was
/// written says so while the usage file takes no more, and is made whole once
/// it does, with no other call. The row is cut short before the next call's
/// look at the round (`report`), or between that look and the job's own
/// (`conduct`), as a post is still owed.
fn a_row_cut_short_is_made_whole_first(kind: ForgeKind) {
    for conduct in [false, true] {
        let owner = clean_panel(kind);
        let usage = owner.dir.join("cli-usage.tsv");
        if conduct {
            owner.jobs.cut.set(Some(Cut::Saved(2)));
        }
        owner.first(&["--prs", &owner.pr]);
        assert_eq!(owner.cli_calls(), [1, 1, 0, 0]);
        assert_eq!(owner.review_rows(), 2);
        let whole = owner.read("cli-usage.tsv");
        let had = owner.review_lines();
        let tear = {
            let (dir, usage, whole) = (owner.dir.clone(), usage.clone(), whole.clone());
            move || {
                let (before, row) = whole.trim_end().rsplit_once('\n').expect("a row");
                let at = before.len() + 1;
                let record = format!("at {at}\n{row}\nassignment 0123456789ab\n");
                fs::write(dir.join(".cli-call-9-1-1"), record).expect("record");
                fs::write(&usage, &whole[..at + row.len() / 2]).expect("usage");
                fs::set_permissions(&usage, fs::Permissions::from_mode(0o444)).expect("mode");
            }
        };
        let held = |rest: &[&str]| {
            let held = owner.first(rest);
            assert_eq!(held.code, 1, "{:?}", held.lines);
            let text = held.lines.join("\n");
            assert!(
                text.contains("\nunsettled the usage of the call "),
                "{text}"
            );
            assert!(last(&held.lines).starts_with("again: "), "{text}");
            assert_eq!(owner.outcomes(&held), [] as [String; 0]);
            assert_eq!(owner.review_lines(), had);
        };
        if conduct {
            owner.at_call("read_issue", usage.clone(), 0, tear);
            held(&["--prs", &owner.pr, "--in-job"]);
            assert_ne!(owner.read("cli-usage.tsv"), whole);
        } else {
            tear();
        }
        held(&[]);
        held(&[]);
        fs::set_permissions(&usage, fs::Permissions::from_mode(0o644)).expect("mode");
        let mut done = owner.first(&[]);
        if conduct {
            // The cut job's end is told first, then another makes the post.
            assert!(last(&done.lines).starts_with("again: "));
            owner.first(&[]);
            done = owner.first(&[]);
        }
        assert_eq!(done.code, 0, "{:?}", done.lines);
        assert_eq!(
            owner.outcomes(&done),
            ["codex answered calls 1", "sonnet answered calls 1"]
        );
        assert_eq!(owner.read("cli-usage.tsv"), whole);
        assert_eq!(owner.review_lines(), ["1 ran codex,sonnet failed -"]);
        assert_eq!(owner.cli_calls(), [1, 1, 0, 0]);
    }
}

/// Acceptance 3: a judge's call that was cut off is made again only once the
/// owner counts it, as the judge's next attempt.
fn an_uncertain_judge_is_not_asked_again_by_itself(kind: ForgeKind) {
    let owner = ready(kind);
    owner.jobs.cut.set(Some(Cut::Judge));
    to_the_end(&owner);
    for _ in 0..2 {
        let held = owner.first(&[]);
        assert_eq!(held.code, 7, "{:?}", held.lines);
        let line = last(&held.lines);
        assert!(line.starts_with("uncertain sort attempt 1 of "), "{line}");
        let way_on = "`LARCH_CLAUDE_PID=\"$PPID\" review-first --run ";
        assert!(line.contains(way_on), "{line}");
        assert!(line.contains(" --step s1 --spent sort`"), "{line}");
        assert_eq!(owner.cli_calls(), [1, 1, 0, 1]);
    }
    // The job's own look holds it too.
    let job = owner.first(&["--prs", &owner.pr, "--in-job"]);
    assert_eq!(job.code, 7, "{:?}", job.lines);
    assert_eq!(owner.cli_calls(), [1, 1, 0, 1]);
    assert_eq!(owner.first(&["--spent", "sort"]).code, 0);
    let done = owner.first(&[]);
    assert_eq!(done.code, 0, "{:?}", done.lines);
    assert_eq!(kept(&done), KEPT);
    assert_eq!(owner.cli_calls(), [1, 1, 0, 2]);
    let spent = owner.read("sort-1-opus-1.md");
    assert!(spent.contains("\nresult: failed "), "{spent}");
    assert!(owner.read("sort-1-opus-2.md").contains("\nresult: ok\n"));
}

/// Acceptance 3: a clean review, with nothing to sort, stays the first
/// review's while its last answer, or that call's ended file, is on no PR, and
/// that post alone is made.
fn a_clean_review_stays_open_while_a_post_is_owed(kind: ForgeKind) {
    let owner = clean_panel(kind);
    owner.jobs.cut.set(Some(Cut::Saved(2)));
    goes_on_to_its_post(&owner, true);

    let owner = clean_panel(kind);
    let forge = Arc::clone(&owner.world.forge);
    let there = owner.dir.join("findings-1-sonnet.md");
    owner.at_call("post_comment", there, 0, move || {
        forge.script_refusal("post_comment", FailureKind::Denied, "no");
    });
    goes_on_to_its_post(&owner, false);
}

/// An owner before its first review, whose reviewers find nothing.
pub(super) fn clean_panel(kind: ForgeKind) -> Owner {
    let owner = ready(kind);
    let clean = |name: &str, claim: &str, none: &str| {
        let path = owner.bin.join(name);
        let text = fs::read_to_string(&path).expect(name);
        assert!(text.contains(claim), "{text}");
        fs::write(path, text.replace(claim, none)).expect(name);
    };
    clean(
        "codex.says",
        "## 1. blocking: X loses its last line\nx.txt:1\nblocking: 1   not blocking: 0",
        "result: none\nfindings: 0",
    );
    clean(
        "sonnet.says",
        "## 1. a wish\\ny.txt:2\\nfindings: 1",
        "result: none\\nfindings: 0",
    );
    owner
}

/// The job ends with the post owed: the next calls make it, with no other
/// call of a reviewer. `job` is whether another job does it, not the next
/// call's own look at what the round's record lacks on the PR.
fn goes_on_to_its_post(owner: &Owner, job: bool) {
    let ended = to_the_end(owner);
    assert!(last(&ended.lines).starts_with("again: "));
    assert_eq!(owner.outcomes(&ended), [] as [String; 0]);
    assert!(owner.dir.join("findings-1-sonnet.md").is_file());
    if job {
        let started = owner.first(&[]);
        assert!(last(&started.lines).starts_with("wait first-1-2\t"));
    }
    let done = owner.first(&[]);
    assert_eq!(done.code, 0, "{:?}", done.lines);
    let end = "answered 1 ran codex,sonnet failed -".to_owned();
    assert!(done.lines.contains(&end), "{:?}", done.lines);
    assert!(
        last(&done.lines).starts_with("next land "),
        "{:?}",
        done.lines
    );
    assert_eq!(kept(&done), [] as [&str; 0]);
    assert_eq!(owner.cli_calls(), [1, 1, 0, 0]);
    // Each posted file has one comment, the last ones too.
    let comments = owner.world.forge.state().changes[&owner.pr]
        .comments
        .clone();
    for entry in fs::read_dir(&owner.dir).expect("dir").flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == "findings-1-sonnet.md" || name.starts_with("inputs-1-sonnet-sonnet-") {
            let marker = format!(":{name} -->");
            let count = comments.iter().filter(|one| one.body.contains(&marker));
            assert_eq!(count.count(), 1, "{name}");
        }
    }
}

/// A round whose reviewers have answered and whose job was cut off before the
/// sorting, for cases that differ from there on; `calls` counts from there.
pub(super) fn before_the_sorting(kind: ForgeKind) -> (Owner, Kept) {
    let owner = ready(kind);
    owner.jobs.cut.set(Some(Cut::After(2)));
    let ended = to_the_end(&owner);
    assert!(last(&ended.lines).starts_with("again: "));
    assert_eq!(owner.cli_calls(), [1, 1, 0, 0]);
    let kept = keep(&owner, "before-sorting");
    (owner, kept)
}

/// The next job of a round that [`before_the_sorting`] kept, and its end.
pub(super) fn sorted_from(owner: &Owner, kept: &Kept, arm: impl FnOnce()) -> Outcome {
    put_back(owner, kept);
    let _ = fs::remove_file(owner.bin.join("calls"));
    arm();
    let started = owner.first(&[]);
    assert!(last(&started.lines).starts_with("wait first-1-2\t"));
    owner.first(&[])
}

/// Acceptance 3: there is no outcome while the sorting record or a call's
/// file is not on the PR. Another job posts it, and nobody is called again.
fn an_unconfirmed_record_holds_the_outcome(kind: ForgeKind) {
    let (owner, before) = before_the_sorting(kind);
    // The file whose post fails: the one written before it, and the posts
    // between the two.
    for (after, skip, lands) in [
        ("sort-1.md", 1, false),
        ("sort-1.md", 1, true),
        ("sort-1.md", 0, false),
    ] {
        let case = format!("{after} {skip} {lands}");
        let forge = Arc::clone(&owner.world.forge);
        let there = owner.dir.join(after);
        let fail = move || {
            if lands {
                // It is there, and the PR can't be read to see it.
                forge.state().landed_refusals = 1;
                let lost = FailureKind::Other;
                forge.script_refusal("comments", lost, "down");
            } else {
                forge.script_refusal("post_comment", FailureKind::Denied, "no");
            }
        };
        let ended = sorted_from(&owner, &before, || {
            owner.at_call("post_comment", there, skip, fail);
        });
        assert_ne!(ended.code, 0, "{case}: {:?}", ended.lines);
        assert!(last(&ended.lines).starts_with("again: "), "{case}");
        assert_eq!(owner.outcomes(&ended), [] as [String; 0], "{case}");
        assert_eq!(owner.review_lines(), [] as [String; 0], "{case}");
        let started = owner.first(&[]);
        assert!(
            last(&started.lines).starts_with("wait first-1-3\t"),
            "{case}: {:?}",
            started.lines
        );
        let done = owner.first(&[]);
        assert_eq!(done.code, 0, "{case}: {:?}", done.lines);
        assert_eq!(kept(&done), KEPT, "{case}");
        assert_eq!(owner.cli_calls(), [0, 0, 0, 1], "{case}");
        for name in ["sort-1.md", "sort-1-opus-1.md", "findings-1-codex.md"] {
            assert_eq!(posted(&owner, name), 1, "{case}: {name}");
        }
    }
}

/// What [`add_other`] adds to a file's text.
const OTHER: &str = "another record's line";

/// Post on `pr`, as the run's account, the round file at `file` with one line
/// more.
fn add_other(forge: &FakeRunForge, pr: &str, file: &Path) {
    let name = file.file_name().expect("name").to_string_lossy();
    let text = fs::read_to_string(file).expect("text") + OTHER;
    let body = rounds::compose_protocol_two_comment("s1", &name, "x", &text).expect("comment");
    let mut state = forge.state();
    state.next_number += 1;
    let id = state.next_number.to_string();
    let comments = &mut state.changes.get_mut(pr).expect("pr").comments;
    comments.push(Comment {
        id,
        author: "run-bot".to_owned(),
        author_id: String::new(),
        trusted: true,
        body,
        created_at: String::new(),
        system: false,
        internal: false,
    });
    drop(state);
}

/// Acceptance 3: a sorting record on the PR with another text than the one
/// here confirms nothing, whatever the record of its post says: there is no
/// outcome until that comment is gone and the PR has the one here.
fn another_sorting_record_on_the_pr_holds_the_outcome(kind: ForgeKind) {
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Other {
        /// There before the post, of which no record is made.
        Before,
        /// Posted a moment before the post, which lands too.
        Beside,
        /// Posted once the post was refused.
        Later,
    }
    let (owner, before) = before_the_sorting(kind);
    for (other, name) in [
        (Other::Before, "sort-1.md"),
        (Other::Beside, "sort-1.md"),
        (Other::Later, "sort-1.md"),
        (Other::Before, "sort-1-opus-1.md"),
    ] {
        let case = format!("{other:?} {name}");
        let (forge, pr, file) = (
            Arc::clone(&owner.world.forge),
            owner.pr.clone(),
            owner.dir.join(name),
        );
        let add = move || add_other(&forge, &pr, &file);
        let there = owner.dir.join("sort-1.md");
        let arm = || match other {
            Other::Before => owner.at_call("comments", there, 0, add.clone()),
            Other::Beside => owner.at_call("post_comment", there, 1, add.clone()),
            Other::Later => {
                let forge = Arc::clone(&owner.world.forge);
                owner.at_call("post_comment", there, 1, move || {
                    forge.script_refusal("post_comment", FailureKind::Denied, "no");
                });
            }
        };
        let held = |done: &Outcome| {
            assert_ne!(done.code, 0, "{case}: {:?}", done.lines);
            assert_eq!(owner.outcomes(done), [] as [String; 0], "{case}");
            assert_eq!(owner.review_lines(), [] as [String; 0], "{case}");
        };
        held(&sorted_from(&owner, &before, arm));
        if other == Other::Later {
            add();
        }
        for number in [3, 4] {
            let started = owner.first(&[]);
            let wait = format!("wait first-1-{number}\t");
            assert!(
                last(&started.lines).starts_with(&wait),
                "{case}: {:?}",
                started.lines
            );
            let ended = owner.first(&[]);
            held(&ended);
            let why = format!("unposted {name} {} holds another", owner.pr);
            assert!(ended.lines.contains(&why), "{case}: {:?}", ended.lines);
        }
        let mut state = owner.world.forge.state();
        let comments = &mut state.changes.get_mut(&owner.pr).expect("pr").comments;
        comments.retain(|one| !one.body.contains(OTHER));
        drop(state);
        let next = owner.first(&[]);
        let done = if last(&next.lines).starts_with("wait ") {
            owner.first(&[])
        } else {
            next
        };
        assert_eq!(done.code, 0, "{case}: {:?}", done.lines);
        assert_eq!(kept(&done), KEPT, "{case}");
        assert_eq!(owner.cli_calls(), [0, 0, 0, 1], "{case}");
        for name in ["sort-1.md", "sort-1-opus-1.md"] {
            assert_eq!(posted(&owner, name), 1, "{case}: {name}");
        }
    }
}

/// Behavior 5: an answer saved by a call that was cut off before its records
/// is that call's: it is posted, and nobody is called for it again.
fn a_saved_answer_of_a_lost_call_is_used(kind: ForgeKind) {
    for (fails, cut) in [(1, Cut::Answered(2)), (0, Cut::Answered(1))] {
        let owner = ready(kind);
        owner.fails("codex", fails);
        owner.jobs.cut.set(Some(cut));
        to_the_end(&owner);
        let calls = fails + 1;
        assert_eq!(owner.cli_calls(), [calls, 0, 0, 0]);
        let answer = owner.read("findings-1-codex.md");
        let why = owner.refused(&["--spent", "codex"]);
        assert!(why.contains("codex has no uncertain call"), "{why}");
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
            [
                format!("codex answered calls {calls}"),
                "sonnet answered calls 1".to_owned()
            ]
        );
        assert_eq!(owner.cli_calls(), [calls, 1, 0, 1], "{cut:?}");
        assert_eq!(owner.read("findings-1-codex.md"), answer);
        assert_eq!(posted(&owner, "findings-1-codex.md"), 1, "{cut:?}");
    }
}

/// #10119: an answer with a private key's BEGIN mark that larch 61.2.0 kept and
/// could not post is set aside and asked for again, also one that a
/// continuation carried, and also when the job is cut off right after it.
fn an_owed_answer_with_a_key_mark_is_replaced(kind: ForgeKind) {
    const FILE: &str = "findings-1-codex.md";
    let begin = ["-----BEGIN ", "PRIVATE KEY-----"].concat();
    let owner = ready(kind);
    owner.jobs.cut.set(Some(Cut::Unposted(1)));
    start(&owner);
    // Before the next call, which posts the records that it finds.
    let earlier = owner.first_call_was_earlier();
    owner.first(&[]);
    let good = owner.read(FILE);
    let marked = good.replace("X loses", &format!("X matches `{begin}` and loses"));
    assert_ne!(marked, good);
    owner.write(FILE, &marked);
    let _ = fs::remove_dir_all(owner.dir.join("posting").join(FILE));
    let before = keep(&owner, "marked");
    let calls = fs::read(owner.bin.join("calls")).expect("calls");
    for (carried, cut) in [
        (false, None),
        (true, None),
        (false, Some(Cut::Before(2))),
        (false, Some(Cut::Answered(1))),
        (true, Some(Cut::During(1))),
    ] {
        put_back(&owner, &before);
        fs::write(owner.bin.join("calls"), &calls).expect("calls");
        if carried {
            write_carried(&owner.dir, &[FILE.to_owned()]).expect("carried");
        }
        owner.jobs.cut.set(cut);
        let started = owner.first(&[]);
        assert!(
            last(&started.lines).starts_with("wait first-1-2\t"),
            "{carried} {cut:?}: {:?}",
            started.lines
        );
        assert_eq!(owner.jobs.cut.get(), None, "{carried} {cut:?}");
        assert_eq!(
            owner.first_calls_records(),
            [earlier.as_str()],
            "{carried} {cut:?}"
        );
        let mut done = owner.first(&[]);
        if cut == Some(Cut::During(1)) {
            // Whether the lost call was paid for only the owner can say.
            for _ in 0..3 {
                if done.code == 7 {
                    break;
                }
                done = owner.first(&[]);
            }
            assert_eq!(done.code, 7, "{carried}: {:?}", done.lines);
            assert_eq!(owner.cli_calls()[0], 2);
            continue;
        }
        if cut.is_some() {
            owner.first(&[]);
            done = owner.first(&[]);
        }
        assert_eq!(done.code, 0, "{carried} {cut:?}: {:?}", done.lines);
        assert_eq!(last(&done.lines), "answered 1 ran codex,sonnet failed -");
        assert_eq!(owner.cli_calls(), [2, 1, 0, 1], "{carried} {cut:?}");
        assert_eq!(owner.read(FILE), good);
        assert_eq!(posted(&owner, FILE), 1);
        let state = owner.world.forge.state();
        let comments = &state.changes[&owner.pr].comments;
        assert!(
            comments
                .iter()
                .all(|comment| !comment.body.contains(&begin))
        );
        drop(state);
    }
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

// The collection asks no forge which one it is. What both show is a whole
// review and a post that is read back.
on_both! {
    one_entry_on_github one_entry_on_gitlab one_entry_collects_the_panel;
    a_lost_reply_on_github a_lost_reply_on_gitlab a_lost_reply_is_no_second_post;
}

on_github! {
    failures_on_github failures_are_retried_then_stood_in_for;
    a_cut_job_on_github a_cut_job_goes_on_with_no_second_call;
    a_post_on_github a_post_nobody_knows_of_is_held;
    uncertain_on_github an_uncertain_call_is_never_made_again_by_itself;
    a_replaced_session_on_github a_replaced_session_is_noted;
    a_spent_retry_on_github a_spent_retry_leaves_the_reviewer_out;
    an_older_review_on_github an_older_review_asks_only_who_is_left;
    a_failed_clone_on_github a_failed_clone_spends_no_call;
    no_panel_on_github a_round_with_no_panel_anywhere_asks_for_one;
    unsorted_on_github an_older_review_is_not_sorted;
    a_row_alone_on_github a_failed_attempt_with_a_row_alone_is_not_made_again;
    another_name_on_github a_live_job_of_another_name_is_waited_for;
    unrecorded_on_github a_charge_that_is_not_recorded_holds_every_call;
    a_last_charge_on_github a_whole_panel_waits_for_its_last_charge;
    a_cut_row_on_github a_row_cut_short_is_made_whole_first;
    another_record_on_github another_sorting_record_on_the_pr_holds_the_outcome;
    a_judge_on_github an_uncertain_judge_is_not_asked_again_by_itself;
    a_clean_review_on_github a_clean_review_stays_open_while_a_post_is_owed;
    unconfirmed_on_github an_unconfirmed_record_holds_the_outcome;
    a_key_mark_on_github an_owed_answer_with_a_key_mark_is_replaced;
    a_saved_answer_on_github a_saved_answer_of_a_lost_call_is_used;
}
