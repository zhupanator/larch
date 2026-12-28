//! The worker that validates the heads of open pull requests with nobody
//! there, and the supervisor that starts it again when it dies.
//!
//! `~/.cache/larch-validate/watch/` holds both:
//!
//! - `supervisor` and `worker`: locks, each held by its process for its life.
//! - `larch-validate`: the supervisor's program, a copy that no clone can lose.
//! - `main/`: a checkout of `main`, from which the worker is built and run.
//! - `heads/`: the checkout in which heads are validated, with its build output.
//! - `events.tsv`: `<time> <head> <event>` lines, so counts survive a restart.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use crate::ASKED;
use crate::covered::{Answer, covered};
use crate::git::{Git, is_id};
use crate::host::{Host, Machine, Step};
use crate::pins::{REPORTED, REPORTED_HEADS, VALIDATION};
use crate::publish;
use crate::queue::{Queue, Request, try_lock, write_whole};
use crate::report::{self, gh};
use crate::worker::{CANCEL, FAILED_CHECK};

const PAUSE: Duration = Duration::from_secs(30);
/// How often a head is validated, and how often its check is started.
const TRIES: usize = 3;
/// A code failure counts once it came twice: some tests have time limits that
/// a loaded Mac can miss.
const CONFIRMED: usize = 2;
/// How long a started check may take before it is started again.
const CHECK_S: u64 = 300;
/// Set to `0`, nothing starts the supervisor.
const SWITCH: &str = "LARCH_VALIDATE_WATCH";

fn home(queue: &Queue) -> PathBuf {
    queue.root.join("watch")
}

/// Start the supervisor unless one runs. It holds its lock as standard input.
pub fn ensure(queue: &Queue, url: &str) -> Result<(), String> {
    if std::env::var_os(SWITCH).is_some_and(|value| value == "0") {
        return Ok(());
    }
    let home = home(queue);
    fs::create_dir_all(&home).map_err(|error| error.to_string())?;
    let Some(lock) = try_lock(&home.join("supervisor"))? else {
        return Ok(());
    };
    let program = home.join("larch-validate");
    let new = home.join(format!("larch-validate.{}", std::process::id()));
    let log = File::create(home.join("supervisor.log")).map_err(|error| error.to_string())?;
    std::env::current_exe()
        .and_then(|myself| fs::copy(myself, &new))
        .and_then(|_| fs::rename(&new, &program))
        .map_err(|error| error.to_string())?;
    let mut command = Command::new(program); // lint-subprocess-via-runner: ok the supervisor outlives its parent, in a crate without dependencies
    command
        .args(["supervise", url])
        .current_dir(&home)
        .stdin(Stdio::from(lock))
        .stderr(log.try_clone().map_err(|error| error.to_string())?)
        .stdout(log)
        .process_group(0);
    command.spawn().map_err(|error| error.to_string())?;
    println!("started the worker that validates open pull requests, see docs/validate.md");
    Ok(())
}

/// Build and run the worker of `main`, again whenever it ends.
pub fn supervise(host: &Machine, queue: &Queue, url: &str) -> Result<(), String> {
    let home = home(queue);
    loop {
        let main = clone(host, &home, "main", url).and_then(|main| {
            Git::new(host, &main).switch("origin/main")?;
            Ok(main)
        });
        let ended = main.and_then(|main| {
            let argv = ["make", "--no-print-directory", "validate-watch-worker"];
            Machine::follow(&Step::new("worker", &main, &argv), &home.join("worker.log"))
        });
        println!("{} the worker ended: {ended:?}", host.now());
        host.sleep(PAUSE);
    }
}

fn clone(host: &dyn Host, home: &Path, name: &str, url: &str) -> Result<PathBuf, String> {
    let root = home.join(name);
    let git = Git::new(host, home);
    if !root.join(".git").exists() {
        git.clone_from(url, name)?;
    }
    let git = Git::new(host, &root);
    git.fetch(&["+refs/heads/main:refs/remotes/origin/main"])?;
    Ok(root)
}

/// One open pull request.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Open {
    number: u64,
    head: String,
    branch: String,
    draft: bool,
}

struct Watch<'a> {
    host: &'a dyn Host,
    home: PathBuf,
    heads: Git<'a>,
}

/// Look after the open pull requests until `main` has another worker.
pub fn work(host: &dyn Host, queue: &Queue, root: &Path) -> Result<(), String> {
    let home = home(queue);
    let Some(_lock) = try_lock(&home.join("worker"))? else {
        return Err("another worker runs".to_owned());
    };
    let url = Git::new(host, root).remote_url()?;
    let myself = Git::new(host, root).head()?;
    let heads = clone(host, &home, "heads", &url)?;
    let watch = Watch {
        host,
        home,
        heads: Git::new(host, &heads),
    };
    loop {
        // One failed look, such as one without a network, ends nothing.
        if let Err(why) = watch.round() {
            println!("{} {why}", host.now());
        }
        match clone(host, &watch.home, "heads", &url)
            .and_then(|_| watch.heads.differs(&myself, "origin/main", VALIDATION))
        {
            Ok(true) => return Ok(()),
            Ok(false) => {}
            Err(why) => println!("{} {why}", host.now()),
        }
        host.sleep(PAUSE);
    }
}

impl Watch<'_> {
    /// Do what is due, and validate one head at most: the next round sees who
    /// is closest to landing by then.
    fn round(&self) -> Result<(), String> {
        let base = self.heads.commit("origin/main")?;
        for open in self.open()? {
            match self.next(&open, &base) {
                Ok(true) => return Ok(()),
                Ok(false) => {}
                // One bad pull request holds up no other.
                Err(why) => println!("{} #{}: {why}", self.host.now(), open.number),
            }
        }
        Ok(())
    }

    /// The operator's own open pull requests to main, the closest to landing
    /// first: those that are ready, then the oldest.
    fn open(&self) -> Result<Vec<Open>, String> {
        let text = gh(
            &self.heads,
            &[
                "pr",
                "list",
                "--state",
                "open",
                "--base",
                "main",
                "--author",
                "@me",
                "--limit",
                "200",
                "--json",
                "number,headRefOid,headRefName,isDraft,isCrossRepository",
                "--jq",
                ".[]|select(.isCrossRepository|not)|[.isDraft,.number,.headRefOid,.headRefName]|map(tostring)|join(\"\\t\")",
            ],
        )?;
        let mut all: Vec<Open> = text.lines().filter_map(parse_open).collect();
        all.sort_by_key(|open| (open.draft, open.number));
        Ok(all)
    }

    /// Bring one pull request a step on. Says whether a validation ran.
    fn next(&self, open: &Open, base: &str) -> Result<bool, String> {
        if self.count(&open.head, "final")? > 0 {
            return Ok(false);
        }
        self.heads.fetch(&[&open.head])?;
        match covered(&self.heads, &open.head, base, open.draft)? {
            Answer::Covered(_) => self.start_check(open, "").map(|()| false),
            Answer::Conflict => Ok(false),
            Answer::Outdated(why) => {
                self.update(open, &why)?;
                Ok(false)
            }
            Answer::Missing(_) if !self.heads.has(&open.head, "crates/larch-validate")? => {
                self.end(
                    open,
                    "The branch is older than `make validate`. Merge main into it.",
                )?;
                Ok(false)
            }
            Answer::Missing(_) => self.validate(open).map(|()| true),
        }
    }

    /// Start the check, again when it gave no answer in time.
    fn start_check(&self, open: &Open, failure: &str) -> Result<(), String> {
        let reported = open.branch.starts_with(REPORTED_HEADS);
        let started = self.count(&open.head, "check")?;
        if started > 0 && (!reported || self.has_checks(open)?) {
            return Ok(());
        }
        if self.last(&open.head, "check")? + CHECK_S > self.host.now() {
            return Ok(());
        }
        if started >= TRIES {
            return self.end(
                open,
                "The receipt exists, but its checks did not arrive. If CI ran twice at this head, delete the older CI run: GitHub gives reported checks to the oldest one.",
            );
        }
        report::start(&self.heads, open.number, &open.head, failure)?;
        self.event(&open.head, "check")
    }

    /// Whether the nine count for the pull request, as GitHub lists them there.
    fn has_checks(&self, open: &Open) -> Result<bool, String> {
        let number = open.number.to_string();
        let passed = ".statusCheckRollup[]|select(.conclusion==\"SUCCESS\")|.name";
        let text = gh(
            &self.heads,
            &[
                "pr",
                "view",
                &number,
                "--json",
                "statusCheckRollup",
                "--jq",
                passed,
            ],
        )?;
        Ok(REPORTED
            .iter()
            .all(|name| text.lines().any(|one| one == *name)))
    }

    /// Let GitHub merge main into the branch, once for a head.
    fn update(&self, open: &Open, why: &str) -> Result<(), String> {
        if self.count(&open.head, "update")? > 0 {
            return self.end(open, why);
        }
        self.event(&open.head, "update")?;
        let path = format!(
            "repos/{{owner}}/{{repo}}/pulls/{}/update-branch",
            open.number
        );
        let head = format!("expected_head_sha={}", open.head);
        gh(&self.heads, &["api", "-X", "PUT", &path, "-f", &head]).map(drop)
    }

    fn validate(&self, open: &Open) -> Result<(), String> {
        self.heads.switch(&open.head)?;
        self.install_tools(open)?;
        let myself = std::env::current_exe().map_err(|error| error.to_string())?;
        let myself = myself.display().to_string();
        let argv = [myself.as_str(), "start", "--automatic"];
        let (code, text) = self
            .host
            .capture(&Step::new("start", &self.heads.root, &argv))?;
        if code != Some(0) {
            // The guard holds the machine, or a tool is missing: no try.
            self.tell_of_machine(open, &text)?;
            return Err(text.trim().to_owned());
        }
        let asked = fs::read_to_string(self.heads.root.join(ASKED));
        let request = asked
            .ok()
            .and_then(|directory| Request::at(PathBuf::from(directory.trim())))
            .ok_or("the validation left no request")?;
        let status = self.wait_for(&request, open)?;
        if status.starts_with("PASS") {
            return self.start_check(open, "");
        }
        if request.path(CANCEL).exists() {
            return Ok(());
        }
        if !request.path(FAILED_CHECK).exists() {
            self.tell_of_machine(open, &status)?;
            self.event(&open.head, "machine")?;
            if self.count(&open.head, "machine")? >= TRIES {
                return self.end(
                    open,
                    "The Mac had a problem each time, so nothing more is tried at this head.",
                );
            }
            return Ok(());
        }
        self.event(&open.head, "failed")?;
        if self.count(&open.head, "failed")? < CONFIRMED {
            return Ok(());
        }
        let why = publish::reason(self.host, &self.home, &status);
        report::start(&self.heads, open.number, &open.head, &why)?;
        self.event(&open.head, "final")
    }

    /// The linters take the versions that the head itself pins, which can differ
    /// from those of main. Without them they would fail as if by the code.
    fn install_tools(&self, open: &Open) -> Result<(), String> {
        if self.count(&open.head, "tools")? > 0 {
            return Ok(());
        }
        let argv = ["make", "--no-print-directory", "validate-tools"];
        let step = publish::closed(&Step::new("tools", &self.heads.root, &argv));
        let (code, text) = self.host.capture(&step)?;
        if code != Some(0) {
            self.tell_of_machine(open, &text)?;
            return Err(format!("the tools were not installed: {}", text.trim()));
        }
        self.event(&open.head, "tools")
    }

    /// The result of a request. One for a head that was replaced is cancelled,
    /// unless somebody else asked for it too.
    fn wait_for(&self, request: &Request, open: &Open) -> Result<String, String> {
        let name = format!("refs/pull/{}/head", open.number);
        loop {
            let alive = request.is_alive()?;
            if let Some(status) = request.status() {
                return Ok(status);
            }
            if !alive {
                return Ok("the validation ended without a result".to_owned());
            }
            let askers = fs::read_dir(request.path("deadlines")).map_or(2, Iterator::count);
            let now = self.heads.remote_ref(&name);
            if askers < 2 && now.is_ok_and(|now| now.is_some_and(|now| now != open.head)) {
                write_whole(&request.path(CANCEL), "the head was replaced")?;
            }
            self.host.sleep(PAUSE);
        }
    }

    /// Say once for a head that the machine keeps it from being validated, at
    /// the first problem: whoever waits for its checks has a deadline.
    fn tell_of_machine(&self, open: &Open, status: &str) -> Result<(), String> {
        if self.count(&open.head, "told")? > 0 {
            return Ok(());
        }
        let why = publish::reason(self.host, &self.home, status);
        self.comment(open, &format!("A problem of the Mac, which says nothing about the code. No check is reported, and the worker tries again once the Mac is fit.\n\n{why}"))?;
        self.event(&open.head, "told")
    }

    /// Say on the pull request why nothing more happens at this head.
    fn end(&self, open: &Open, why: &str) -> Result<(), String> {
        self.comment(open, why)?;
        self.event(&open.head, "final")
    }

    fn comment(&self, open: &Open, why: &str) -> Result<(), String> {
        let body = self.home.join("comment.md");
        let text = format!(
            "`make validate` gives no receipt for {}.\n\n{why}\n",
            open.head
        );
        write_whole(&body, &text)?;
        let body = body.display().to_string();
        let number = open.number.to_string();
        gh(
            &self.heads,
            &["pr", "comment", &number, "--body-file", &body],
        )
        .map(drop)
    }

    fn event(&self, head: &str, event: &str) -> Result<(), String> {
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.home.join("events.tsv"))
            .and_then(|mut file| writeln!(file, "{}\t{head}\t{event}", self.host.now()))
            .map_err(|error| error.to_string())
    }

    /// The times of an event of a head.
    fn times(&self, head: &str, event: &str) -> Result<Vec<u64>, String> {
        let text = match fs::read_to_string(self.home.join("events.tsv")) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
            read => read.map_err(|error| error.to_string())?,
        };
        let wanted = format!("\t{head}\t{event}");
        Ok(text
            .lines()
            .filter_map(|line| line.strip_suffix(&wanted)?.parse().ok())
            .collect())
    }

    fn count(&self, head: &str, event: &str) -> Result<usize, String> {
        self.times(head, event).map(|times| times.len())
    }

    fn last(&self, head: &str, event: &str) -> Result<u64, String> {
        Ok(self.times(head, event)?.last().copied().unwrap_or(0))
    }
}

fn parse_open(line: &str) -> Option<Open> {
    let mut words = line.split('\t');
    let draft = words.next()? == "true";
    let number = words.next()?.parse().ok()?;
    let head = words.next().filter(|head| is_id(head))?.to_owned();
    let branch = words.next()?.to_owned();
    Some(Open {
        number,
        head,
        branch,
        draft,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{FakeHost, Home};
    use crate::git::receipt_of;
    use std::cell::Cell;
    use std::rc::Rc;

    const HEAD: &str = "1111111111111111111111111111111111111111";
    const BASE: &str = "9999999999999999999999999999999999999999";
    const TREE: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    /// What the fake GitHub and the fake validation say. A test changes it.
    struct Facts {
        receipt: Cell<bool>,
        checks: Cell<bool>,
        other_validation: Cell<bool>,
        starts: Cell<bool>,
        has_tools: Cell<bool>,
        branch: Cell<&'static str>,
        /// The head was replaced, and the validation ends right after the look
        /// that shows it.
        replaced: Cell<bool>,
    }

    struct Scene {
        home: Home,
        host: FakeHost,
        facts: Rc<Facts>,
        request: Request,
        _alive: File,
    }

    impl Scene {
        fn new() -> Self {
            let home = Home::new(tempfile::tempdir().expect("home"));
            let queue = Queue::open(home.path().join("state")).expect("queue");
            let (request, alive) = queue.add(HEAD).expect("request");
            fs::write(request.path("deadlines").join("1"), "1").expect("asker");
            let asked = home.path().join(ASKED);
            fs::create_dir_all(asked.parent().expect("parent")).expect("directory");
            fs::write(asked, request.directory.display().to_string()).expect("asked");
            let facts = Rc::new(Facts {
                receipt: Cell::new(false),
                checks: Cell::new(false),
                other_validation: Cell::new(false),
                starts: Cell::new(true),
                has_tools: Cell::new(true),
                branch: Cell::new("receipt-proof/x"),
                replaced: Cell::new(false),
            });
            let host = FakeHost::default();
            host.clock.set(1_000);
            let known = Rc::clone(&facts);
            let validation = request.clone();
            host.answers(move |line| {
                let receipt = receipt_of(TREE);
                let text = match line {
                    _ if line.starts_with("gh pr list") => {
                        format!("false\t7\t{HEAD}\t{}", known.branch.get())
                    }
                    _ if line.starts_with("gh pr view") && known.checks.get() => {
                        REPORTED.join("\n")
                    }
                    _ if line.contains("ls-remote") && line.contains(&receipt) => {
                        if known.receipt.get() {
                            format!("{HEAD}\t{receipt}")
                        } else {
                            String::new()
                        }
                    }
                    _ if line.contains("refs/pull/7/head") && known.replaced.get() => {
                        validation.end("FAIL cancelled\n").expect("a status");
                        format!("{BASE}\trefs/pull/7/head")
                    }
                    _ if line.contains("refs/heads/main") => format!("{BASE}\trefs/heads/main"),
                    _ if line.contains("^{tree}") || line.contains("merge-tree") => TREE.to_owned(),
                    _ if line.contains("origin/main^{commit}") => BASE.to_owned(),
                    _ if line.contains("--format=%P") => BASE.to_owned(),
                    _ if line.contains("ls-tree") => "a directory".to_owned(),
                    _ if line.contains("diff --quiet") && known.other_validation.get() => {
                        return Some((Some(1), String::new()));
                    }
                    _ if line.ends_with("validate-tools") && !known.has_tools.get() => {
                        return Some((Some(2), "FAIL no network".to_owned()));
                    }
                    _ if line.ends_with("start --automatic") && !known.starts.get() => {
                        return Some((Some(1), "FAIL MACHINE fseventsd grew".to_owned()));
                    }
                    _ => String::new(),
                };
                Some((Some(0), text))
            });
            Self {
                home,
                host,
                facts,
                request,
                _alive: alive,
            }
        }

        /// The validation ends so, whenever it is asked.
        fn ends(&self, status: &str, check: Option<&str>) {
            self.request.end(status).expect("a status");
            if let Some(check) = check {
                fs::write(self.request.path(FAILED_CHECK), check).expect("failed check");
            }
        }

        /// One round of a worker that has just started, so nothing but the
        /// files carries over from one round to the next.
        fn round(&self) {
            let watch = Watch {
                host: &self.host,
                home: self.home.path().to_owned(),
                heads: Git::new(&self.host, self.home.path()),
            };
            watch.round().expect("a round");
        }

        fn asked(&self, part: &str) -> usize {
            let asked = self.host.asked.borrow();
            asked.iter().filter(|line| line.contains(part)).count()
        }

        fn later(&self) {
            self.host.clock.set(self.host.clock.get() + CHECK_S);
        }

        fn comment(&self) -> String {
            fs::read_to_string(self.home.path().join("comment.md")).expect("a comment")
        }
    }

    #[test]
    fn a_receipt_needs_no_validation_and_missing_checks_are_asked_again() {
        let scene = Scene::new();
        scene.facts.receipt.set(true);
        scene.round();
        scene.round();
        assert_eq!(scene.asked("gh workflow run"), 1, "it still runs");
        for _ in 0..5 {
            scene.later();
            scene.round();
        }
        assert_eq!(scene.asked("gh workflow run"), TRIES);
        assert_eq!(scene.asked("gh pr comment"), 1);
        assert!(scene.comment().contains("delete the older CI run"));
        assert_eq!(scene.asked("start --automatic"), 0);
    }

    #[test]
    fn checks_that_came_are_not_asked_again() {
        let scene = Scene::new();
        scene.facts.receipt.set(true);
        scene.round();
        scene.facts.checks.set(true);
        scene.later();
        scene.round();
        assert_eq!(scene.asked("gh workflow run"), 1);
    }

    #[test]
    fn a_head_that_ci_still_checks_is_recorded_once() {
        let scene = Scene::new();
        scene.facts.receipt.set(true);
        scene.facts.branch.set("7-feature");
        for _ in 0..3 {
            scene.round();
            scene.later();
        }
        assert_eq!(scene.asked("gh workflow run"), 1);
        assert_eq!(scene.asked("gh pr comment"), 0);
    }

    #[test]
    fn a_missing_receipt_is_made_and_its_check_started() {
        let scene = Scene::new();
        scene.ends("PASS in 5 s\n", None);
        scene.round();
        assert_eq!(scene.asked("start --automatic"), 1);
        assert_eq!(scene.asked("gh workflow run"), 1);
        assert_eq!(scene.asked(&format!("head={HEAD}")), 1);
    }

    #[test]
    fn a_failure_of_the_code_is_reported_once_it_came_twice() {
        let scene = Scene::new();
        scene.ends(
            "FAIL tests failed, see /Users/a/log\nit broke\n",
            Some("tests"),
        );
        scene.round();
        assert_eq!(scene.asked("gh workflow run"), 0);
        for _ in 0..3 {
            scene.round();
        }
        assert_eq!(scene.asked("start --automatic"), CONFIRMED);
        assert_eq!(scene.asked("gh workflow run"), 1);
        assert_eq!(scene.asked("failure=tests failed"), 1);
        assert_eq!(scene.asked("/Users/a"), 0);
    }

    #[test]
    fn a_problem_of_the_machine_is_told_at_once_and_reports_no_check() {
        let scene = Scene::new();
        scene.ends("MACHINE fseventsd grew\n", None);
        scene.round();
        assert_eq!(scene.asked("gh pr comment"), 1);
        assert!(scene.comment().contains("fseventsd grew"));
        for _ in 0..5 {
            scene.round();
        }
        assert_eq!(scene.asked("start --automatic"), TRIES);
        assert_eq!(scene.asked("gh pr comment"), 2);
        assert_eq!(scene.asked("gh workflow run"), 0);
    }

    #[test]
    fn a_head_gets_its_own_tools_before_it_is_judged() {
        let scene = Scene::new();
        scene.facts.has_tools.set(false);
        scene.ends("FAIL tests failed\n", Some("tests"));
        for _ in 0..3 {
            scene.round();
        }
        assert_eq!(scene.asked("start --automatic"), 0);
        assert_eq!(scene.asked("gh pr comment"), 1);
        scene.facts.has_tools.set(true);
        for _ in 0..3 {
            scene.round();
        }
        assert_eq!(
            scene.asked("validate-tools"),
            4,
            "once more, and it is kept"
        );
        assert_eq!(scene.asked("start --automatic"), CONFIRMED);
    }

    #[test]
    fn a_hold_of_the_guard_is_told_once_and_costs_no_try() {
        let scene = Scene::new();
        scene.facts.starts.set(false);
        for _ in 0..5 {
            scene.round();
        }
        assert_eq!(scene.asked("gh pr comment"), 1);
        scene.facts.starts.set(true);
        scene.ends("PASS in 5 s\n", None);
        scene.round();
        assert_eq!(scene.asked("gh workflow run"), 1);
    }

    #[test]
    fn a_head_that_was_replaced_is_cancelled_unless_somebody_else_asked() {
        for (askers, cancelled) in [(1, true), (2, false)] {
            let scene = Scene::new();
            scene.facts.replaced.set(true);
            for asker in 1..=askers {
                let path = scene.request.path("deadlines").join(asker.to_string());
                fs::write(path, "1").expect("asker");
            }
            let watch = Watch {
                host: &scene.host,
                home: scene.home.path().to_owned(),
                heads: Git::new(&scene.host, scene.home.path()),
            };
            let open = parse_open(&format!("false\t7\t{HEAD}\tx")).expect("open");
            let ended = watch.wait_for(&scene.request, &open);
            assert_eq!(ended, Ok("FAIL cancelled\n".to_owned()));
            assert_eq!(scene.request.path(CANCEL).exists(), cancelled);
        }
    }

    #[test]
    fn another_validation_on_main_updates_the_branch_once() {
        let scene = Scene::new();
        scene.facts.other_validation.set(true);
        for _ in 0..3 {
            scene.round();
        }
        assert_eq!(scene.asked("pulls/7/update-branch"), 1);
        assert_eq!(scene.asked(&format!("expected_head_sha={HEAD}")), 1);
        assert_eq!(scene.asked("start --automatic"), 0);
        assert_eq!(scene.asked("gh pr comment"), 1);
    }

    #[test]
    fn those_ready_come_first_and_then_the_oldest() {
        let host = FakeHost::default();
        host.answers(|_| {
            let rows = [("true", 1), ("false", 9), ("false", 4)];
            let text = rows.map(|(draft, number)| format!("{draft}\t{number}\t{HEAD}\tx"));
            Some((Some(0), text.join("\n")))
        });
        let watch = Watch {
            host: &host,
            home: PathBuf::new(),
            heads: Git::new(&host, Path::new("/clone")),
        };
        let numbers: Vec<u64> = watch
            .open()
            .expect("the open ones")
            .iter()
            .map(|open| open.number)
            .collect();
        assert_eq!(numbers, [4, 9, 1]);
        assert!(host.was_asked("--author @me"));
    }
}
