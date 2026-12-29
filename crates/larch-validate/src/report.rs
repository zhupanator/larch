//! The check of a receipt, which `.github/workflows/receipt-check.yaml` runs on
//! `main`, and the call that starts it.

use std::path::Path;
use std::time::Duration;

use crate::covered::{Answer, by_receipt, covered, outdated};
use crate::git::{Git, is_id};
use crate::host::Host;
use crate::pins::{FAILED, REPORTED};

const WORKFLOW: &str = "receipt-check.yaml";
const MAIN_REF: &str = "refs/heads/main";
/// The field of the API that lets a check wait.
const WAITS: &str = "status=queued";
/// A job without conditions, which each CI run of a pull request has from its
/// start.
const EVERY_RUN: &str = "gitleaks";
/// How often a check that has to be taken back is tried.
const RECALLS: u32 = 3;
/// How often to look for the merge that GitHub makes in the background.
const LOOKS: u32 = 10;
/// The longest reason of a failure, in characters.
pub const REASON: usize = 20_000;
/// Begins the title of each check that a receipt or a failure gives. CI's own
/// jobs have the same names, but not this title.
const TITLE: &str = "make validate: ";

/// What a request names: the pull request, its head and the tip of `main`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asked {
    pub number: u64,
    pub head: String,
    pub base: String,
}

impl Asked {
    pub fn parse(words: &[String]) -> Result<Self, String> {
        let [number, head, base] = words else {
            return Err("check needs a pull request, its head and its base".to_owned());
        };
        if !is_id(head) || !is_id(base) {
            return Err("the head and the base must be full commit ids".to_owned());
        }
        Ok(Self {
            number: number.parse().map_err(|_| "no number of a pull request")?,
            head: head.clone(),
            base: base.clone(),
        })
    }
}

pub fn gh(git: &Git, arguments: &[&str]) -> Result<String, String> {
    match git.ask("gh", arguments)? {
        (Some(0), text) => Ok(text.trim_end().to_owned()),
        (_, text) => Err(format!("gh {} failed: {}", arguments[0], text.trim())),
    }
}

/// The branch of the pull request, or why the request is outdated. A fork is an
/// error.
fn look(git: &Git, asked: &Asked) -> Result<Result<String, String>, String> {
    let path = format!("repos/{{owner}}/{{repo}}/pulls/{}", asked.number);
    let fields = "[.state,.head.sha,.head.repo.full_name,.base.repo.full_name,.base.ref,.head.ref]|map(tostring)|join(\"\\t\")";
    let text = gh(git, &["api", &path, "--jq", fields])?;
    let words: Vec<&str> = text.split('\t').collect();
    let [state, head, from, to, target, branch] = words.as_slice() else {
        return Err(format!("GitHub describes no pull request: {text}"));
    };
    if from != to || *target != "main" {
        return Err("only pull requests of this repository to main are checked".to_owned());
    }
    if *state != "open" || *head != asked.head {
        return Ok(Err(format!("it is {state}, at {head}")));
    }
    let main = git.remote_ref(MAIN_REF)?;
    if main.as_ref() != Some(&asked.base) {
        return Ok(Err("main has moved".to_owned()));
    }
    Ok(Ok((*branch).to_owned()))
}

/// Whether GitHub's own merge of the head has the tree that git makes. GitHub
/// makes none anew when main moves, so it may be one with an earlier main. The
/// merge with main as it is now is judged by `covered`.
fn github_agrees(host: &dyn Host, git: &Git, asked: &Asked) -> Result<bool, String> {
    let name = format!("refs/pull/{}/merge", asked.number);
    for _ in 0..LOOKS {
        if let Some(merge) = git.remote_ref(&name)? {
            git.fetch(&[&merge])?;
            if let [main, head] = git.parents(&merge)?.as_slice()
                && *head == asked.head
                && git.is_on_line_of(main, &asked.base)?
            {
                let tree = git.tree(&merge)?;
                return match git.merged(main, head)? {
                    Some(ours) if ours == tree => Ok(true),
                    _ => Err("GitHub's merge differs from git's".to_owned()),
                };
            }
        }
        host.sleep(Duration::from_secs(3));
    }
    Ok(false)
}

/// A check that GitHub Actions gave at a commit.
struct Given {
    id: u64,
    suite: u64,
    /// It is an answer of `receipt-check`, and no job of CI.
    reported: bool,
    /// None while it runs.
    conclusion: Option<String>,
    name: String,
}

/// Every check of GitHub Actions at a commit, those of older runs too.
fn given(git: &Git, head: &str) -> Result<Vec<Given>, String> {
    let path =
        format!("repos/{{owner}}/{{repo}}/commits/{head}/check-runs?filter=all&per_page=100");
    let rows = format!(
        ".check_runs[]|select(.app.slug==\"github-actions\")|[.id,.check_suite.id,(.output.title//\"\"|startswith(\"{TITLE}\")),.status,.conclusion,.name]|map(tostring)|join(\"\\t\")"
    );
    let text = gh(git, &["api", "--paginate", &path, "--jq", &rows])?;
    let parse = |line: &str| {
        let mut words = line.splitn(6, '\t');
        Some(Given {
            id: words.next()?.parse().ok()?,
            suite: words.next()?.parse().ok()?,
            reported: words.next()?.parse().ok()?,
            conclusion: {
                let ended = words.next()? == "completed";
                let conclusion = words.next()?;
                ended.then(|| conclusion.to_owned())
            },
            name: words.next()?.to_owned(),
        })
    };
    text.lines()
        .map(|line| parse(line).ok_or_else(|| format!("GitHub describes no check: {line}")))
        .collect()
}

/// How the last of the checks with this name in a suite ended.
fn conclusion<'a>(all: &'a [Given], suite: u64, name: &str) -> Option<&'a str> {
    all.iter()
        .filter(|one| one.suite == suite && one.name == name)
        .max_by_key(|one| one.id)?
        .conclusion
        .as_deref()
}

/// How CI ended the nine in the suite of one of its runs, for a pull request
/// whose checks it gives itself. None while one of them is missing or runs.
pub fn answer_of_ci(
    git: &Git,
    head: &str,
    suite: u64,
) -> Result<Option<Vec<(&'static str, String)>>, String> {
    let all = given(git, head)?;
    Ok(REPORTED
        .iter()
        .map(|name| conclusion(&all, suite, name).map(|how| (*name, how.to_owned())))
        .collect())
}

/// Whether CI agrees, check by check, with an answer that is only recorded. A
/// failure is an answer on one of the nine, and none on the others.
fn compared(passed: bool, ci: Option<&[(&str, String)]>) -> String {
    let Some(ci) = ci else {
        return "CI has not finished the nine in the run to compare with, so nothing is compared"
            .to_owned();
    };
    let mut agree = true;
    let mut told = Vec::new();
    for (name, how) in ci {
        // GitHub lets a required check that was skipped or is neutral pass.
        let good = ["success", "skipped", "neutral"].contains(&how.as_str());
        if passed || *name == FAILED {
            agree &= good == passed;
            if !good || !passed {
                told.push(format!("{name} is {how}"));
            }
        } else if !good {
            told.push(format!("{name} is {how}, with no answer here"));
        }
    }
    let here = if passed {
        "all nine passed".to_owned()
    } else {
        format!("{FAILED} failed")
    };
    let word = if agree { "agrees" } else { "differs" };
    if told.is_empty() {
        return format!("CI {word}: {here}");
    }
    format!("CI {word}: {here} here, and in CI {}", told.join(", "))
}

/// One run of the CI workflow, whose checks stand in its suite.
pub struct Run {
    pub id: u64,
    pub suite: u64,
    /// A run that is started again keeps its number and its suite.
    pub attempt: u64,
    pub ended: bool,
    /// It is of the pull request, and not started by hand or for another one.
    pub own: bool,
}

/// CI's newest run for the pull request, the one whose checks count.
pub fn newest(runs: &[Run]) -> Option<&Run> {
    runs.iter().rfind(|run| run.own)
}

/// The CI runs at the head of a pull request, the oldest first.
pub fn runs_of_ci(git: &Git, number: u64, head: &str, branch: &str) -> Result<Vec<Run>, String> {
    let path = format!(
        "repos/{{owner}}/{{repo}}/actions/workflows/ci.yaml/runs?head_sha={head}&per_page=100"
    );
    let rows = ".workflow_runs[]|[.id,.check_suite_id,.run_attempt,.status,.event,.head_repository.full_name==.repository.full_name,([.pull_requests[].number|tostring]|join(\",\")),.head_branch]|map(tostring)|join(\"\\t\")";
    let text = gh(git, &["api", &path, "--jq", rows])?;
    let parse = |line: &str| {
        let words: Vec<&str> = line.split('\t').collect();
        let [id, suite, attempt, status, event, from_here, numbers, from] = words.as_slice() else {
            return None;
        };
        // GitHub names no pull request in some runs. Then the branch decides.
        let named = numbers.is_empty() || numbers.split(',').any(|one| one == number.to_string());
        Some(Run {
            id: id.parse().ok()?,
            suite: suite.parse().ok()?,
            attempt: attempt.parse().ok()?,
            ended: *status == "completed",
            own: *event == "pull_request" && *from_here == "true" && *from == branch && named,
        })
    };
    let mut runs = text
        .lines()
        .map(|line| parse(line).ok_or_else(|| format!("GitHub describes no run: {line}")))
        .collect::<Result<Vec<_>, _>>()?;
    runs.sort_by_key(|run| run.id);
    Ok(runs)
}

/// The suites that hold what a receipt gives, or a confirmed failure. CI's own
/// jobs with these names don't count.
pub fn suites_with_checks(git: &Git, head: &str, failure: bool) -> Result<Vec<u64>, String> {
    let mut all = given(git, head)?;
    all.retain(|one| one.reported);
    let holds = |suite: u64| {
        if failure {
            conclusion(&all, suite, FAILED) == Some("failure")
        } else {
            REPORTED
                .iter()
                .all(|name| conclusion(&all, suite, name) == Some("success"))
        }
    };
    let mut suites: Vec<u64> = all.iter().map(|one| one.suite).collect();
    suites.sort_unstable();
    suites.dedup();
    suites.retain(|suite| holds(*suite));
    Ok(suites)
}

/// Check one request and report the answer. `RECEIPT_FAILURE` holds the reason
/// of a validation that was confirmed to fail, and `RECEIPT_SUITE` the suite of
/// the CI run with which an answer that is only recorded is compared.
pub fn check(host: &dyn Host, root: &Path, words: &[String]) -> Result<(), String> {
    let failure = std::env::var("RECEIPT_FAILURE").unwrap_or_default();
    let suite = match std::env::var("RECEIPT_SUITE").unwrap_or_default().as_str() {
        "" => None,
        suite => Some(suite.parse().map_err(|_| "no number of a check suite")?),
    };
    let asked = Asked::parse(words)?;
    println!("{}", answer(host, root, &asked, &failure, suite)?);
    Ok(())
}

fn answer(
    host: &dyn Host,
    root: &Path,
    asked: &Asked,
    failure: &str,
    suite: Option<u64>,
) -> Result<String, String> {
    let git = Git::new(host, root);
    let dropped = |why: &str| Ok(format!("outdated, nothing reported: {why}"));
    let branch = match look(&git, asked)? {
        Ok(branch) => branch,
        Err(why) => return dropped(&why),
    };
    git.fetch(&[&asked.base, &asked.head])?;
    if !github_agrees(host, &git, asked)? {
        return dropped("GitHub has no merge of this head and base");
    }
    let (conclusion, names, why) = match (covered(&git, &asked.head, &asked.base)?, failure.trim())
    {
        (Answer::Covered(why), _) => ("success", &REPORTED[..], why),
        (Answer::Missing(_), failure) if !failure.is_empty() => {
            ("failure", &[FAILED][..], failure.to_owned())
        }
        (Answer::Conflict, _) => return dropped("it conflicts with main"),
        (Answer::Missing(why) | Answer::Outdated(why), _) => {
            return Ok(format!("no receipt, nothing reported: {why}"));
        }
    };
    // Another push can have come meanwhile.
    if let Err(why) = look(&git, asked)? {
        return dropped(&why);
    }
    if !by_receipt(&git, &asked.base, &branch)? {
        let compared = match suite {
            Some(suite) => {
                let ci = answer_of_ci(&git, &asked.head, suite)?;
                compared(conclusion == "success", ci.as_deref())
            }
            None => "No CI run was named, so nothing is compared".to_owned(),
        };
        return Ok(format!("only recorded: {conclusion}: {why}\n{compared}"));
    }
    let give_it = |name: &str| {
        let how = format!("conclusion={conclusion}");
        give(&git, &asked.head, name, &how, conclusion, &why)
    };
    // `FAILED` waits until the others are there, so that an answer that breaks
    // off lets nothing merge, whatever CI's own jobs gave.
    if conclusion == "success" {
        give(&git, &asked.head, FAILED, WAITS, "waits", &why)?;
        for name in names.iter().filter(|name| **name != FAILED) {
            give_it(name)?;
        }
        if let Some(why) = since_asked(&git, asked)? {
            return Ok(format!("outdated, {FAILED} waits: {why}"));
        }
    }
    // One that seems to fail can have reached GitHub all the same.
    let last = give_it(FAILED);
    if conclusion == "failure" {
        last?;
    } else {
        // `recall` can have run for a newer main before this answer was there.
        let since = match last.and_then(|()| since_asked(&git, asked)) {
            Ok(since) => since.map(ToOwned::to_owned),
            Err(why) => Some(why),
        };
        if let Some(why) = since {
            insist(host, || take_back(&git, &asked.head, &why))?;
            return Err(format!("reported success and took it back: {why}"));
        }
    }
    Ok(format!("reported {conclusion}: {why}"))
}

/// Why a success is not right any more, when `main` has moved since it was asked
/// for.
fn since_asked(git: &Git, asked: &Asked) -> Result<Option<&'static str>, String> {
    let base = tip_of_main(git)?;
    if base == asked.base {
        return Ok(None);
    }
    git.fetch(&[&base])?;
    outdated(git, &asked.head, &base)
}

fn tip_of_main(git: &Git) -> Result<String, String> {
    git.remote_ref(MAIN_REF)?
        .ok_or_else(|| "the remote has no main branch".to_owned())
}

/// Try a few times, since what fails here leaves a pull request that can merge.
fn insist<T>(host: &dyn Host, work: impl Fn() -> Result<T, String>) -> Result<T, String> {
    for _ in 1..RECALLS {
        match work() {
            Ok(done) => return Ok(done),
            Err(why) => println!("trying again: {why}"),
        }
        host.sleep(Duration::from_secs(10));
    }
    work()
}

/// Give one check at a head. `how` is its status or conclusion, as a field of the
/// API.
fn give(
    git: &Git,
    head: &str,
    name: &str,
    how: &str,
    title: &str,
    why: &str,
) -> Result<(), String> {
    gh(
        git,
        &[
            "api",
            "repos/{owner}/{repo}/check-runs",
            "-f",
            &format!("name={name}"),
            "-f",
            &format!("head_sha={head}"),
            "-f",
            how,
            "-f",
            &format!("output[title]={TITLE}{title}"),
            "-f",
            &format!("output[summary]={why}"),
            "--jq",
            ".id",
        ],
    )
    .map(drop)
}

/// The check `FAILED` in the newest run of CI, the one that counts, if it lets a
/// pull request merge. GitHub takes one that was skipped or is neutral as good.
fn good(all: &[Given]) -> Option<&Given> {
    let newest = all
        .iter()
        .filter(|one| [FAILED, EVERY_RUN].contains(&one.name.as_str()))
        .map(|one| one.suite)
        .max()?;
    let last = all
        .iter()
        .filter(|one| one.suite == newest && one.name == FAILED)
        .max_by_key(|one| one.id)?;
    let how = last.conclusion.as_deref()?;
    ["success", "skipped", "neutral"]
        .contains(&how)
        .then_some(last)
}

/// Let `FAILED` wait again, and see that it does. If it failed, it would start a
/// fixer. GitHub chooses the suite, so a later run of CI can still hold a good
/// one.
fn take_back(git: &Git, head: &str, why: &str) -> Result<(), String> {
    give(git, head, FAILED, WAITS, "waits", why)?;
    if good(&given(git, head)?).is_none() {
        return Ok(());
    }
    Err(format!(
        "{FAILED} is still good at {head}, so it can merge; update its branch"
    ))
}

/// Take back the checks of the open pull requests that `main` as it is now
/// wants validated anew. Without a rule that a branch be up to date, they would
/// stay good at an unchanged head.
pub fn recall(host: &dyn Host, root: &Path) -> Result<(), String> {
    let git = Git::new(host, root);
    insist(host, || sweep(&git))
}

/// One look at every open pull request, those to another branch too, since they
/// can be aimed at `main` later. What was taken back is not good any more, so a
/// second look leaves it alone.
fn sweep(git: &Git) -> Result<(), String> {
    let base = tip_of_main(git)?;
    git.fetch(&[&base])?;
    let text = gh(
        git,
        &[
            "api",
            "--paginate",
            "repos/{owner}/{repo}/pulls?state=open&per_page=100",
            "--jq",
            ".[]|[.number,.head.sha,.head.ref]|map(tostring)|join(\"\\t\")",
        ],
    )?;
    let mut failed = Vec::new();
    for line in text.lines() {
        let words: Vec<&str> = line.split('\t').collect();
        let [number, head, branch] = words.as_slice() else {
            return Err(format!("GitHub describes no pull request: {line}"));
        };
        if !is_id(head) {
            return Err(format!("GitHub names no commit of #{number}: {head}"));
        }
        match recall_one(git, head, branch, &base) {
            Ok(Some(why)) => println!("#{number} at {head}: taken back: {why}"),
            Ok(None) => {}
            Err(why) => failed.push(format!("#{number}: {why}")),
        }
    }
    if failed.is_empty() {
        return Ok(());
    }
    Err(format!(
        "main may no longer accept the checks of these:\n{}",
        failed.join("\n")
    ))
}

/// Where CI's own jobs give the checks, only those that a receipt gave earlier
/// are taken back.
fn recall_one(
    git: &Git,
    head: &str,
    branch: &str,
    base: &str,
) -> Result<Option<&'static str>, String> {
    let all = given(git, head)?;
    let Some(one) = good(&all) else {
        return Ok(None);
    };
    if !one.reported && !by_receipt(git, base, branch)? {
        return Ok(None);
    }
    git.fetch(&[head])?;
    let why = outdated(git, head, base)?;
    if let Some(why) = why {
        take_back(git, head, why)?;
    }
    Ok(why)
}

/// Start the check for a pull request, with a reason when its code failed, and
/// with the suite of the CI run to compare with once that has ended.
pub fn start(
    git: &Git,
    number: u64,
    head: &str,
    failure: &str,
    suite: Option<u64>,
) -> Result<(), String> {
    let base = tip_of_main(git)?;
    let reason: String = failure.chars().take(REASON).collect();
    gh(
        git,
        &[
            "workflow",
            "run",
            WORKFLOW,
            "--ref",
            "main",
            "-f",
            &format!("pr={number}"),
            "-f",
            &format!("head={head}"),
            "-f",
            &format!("base={base}"),
            "-f",
            &format!("failure={reason}"),
            "-f",
            &format!(
                "suite={}",
                suite.map_or_else(String::new, |suite| suite.to_string())
            ),
        ],
    )
    .map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::FakeHost;
    use crate::git::receipt_of;
    use crate::pins::{GIVER, PROOF_HEADS};
    use std::cell::{Cell, RefCell};

    const HEAD: &str = "1111111111111111111111111111111111111111";
    const BASE: &str = "9999999999999999999999999999999999999999";
    const MERGE: &str = "5555555555555555555555555555555555555555";
    const TREE: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const OTHER: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    type Change = fn(&str, usize) -> Option<String>;

    /// The answer about a pull request whose head has a receipt, and how many
    /// checks were reported. `change` alters one fact: it is given a command
    /// line and how often the pull request was looked at before.
    fn judge(failure: &str, change: Change) -> (Result<String, String>, Vec<String>) {
        judge_with(failure, change)
    }

    fn judge_with(
        failure: &str,
        change: impl Fn(&str, usize) -> Option<String> + 'static,
    ) -> (Result<String, String>, Vec<String>) {
        let host = FakeHost::default();
        let looks = Cell::new(0);
        host.answers(move |line| {
            let looked = looks.get();
            if line.contains("/pulls/7 ") {
                looks.set(looked + 1);
            }
            if let Some(text) = change(line, looked) {
                return Some((Some(0), text));
            }
            let receipt = receipt_of(TREE);
            let text = match line {
                _ if line.contains("/pulls/7 ") => pull("open", HEAD, "a/b", "receipt-proof/x"),
                _ if line.contains("refs/heads/main") => format!("{BASE}\trefs/heads/main"),
                _ if line.contains("refs/pull/7/merge") => format!("{MERGE}\trefs/pull/7/merge"),
                _ if line.contains("ls-remote") => format!("{HEAD}\t{receipt}"),
                _ if line.contains(&format!(":{GIVER}")) => "ci".to_owned(),
                _ if line.contains(GIVER) => "a file".to_owned(),
                _ if line.contains("check-runs -f") => "1".to_owned(),
                _ if line.contains("--format=%P") => format!("{BASE} {HEAD}"),
                _ if line.contains("--first-parent") => format!("{BASE}\n{OTHER}"),
                _ if line.contains("^{tree}") || line.contains("merge-tree") => TREE.to_owned(),
                _ => String::new(),
            };
            Some((Some(0), text))
        });
        let asked = Asked {
            number: 7,
            head: HEAD.to_owned(),
            base: BASE.to_owned(),
        };
        let told = answer(&host, Path::new("/clone"), &asked, failure, Some(1));
        let reported = host
            .asked
            .borrow()
            .iter()
            .filter(|line| line.contains("check-runs -f"))
            .cloned()
            .collect();
        (told, reported)
    }

    fn pull(state: &str, head: &str, from: &str, branch: &str) -> String {
        format!("{state}\t{head}\t{from}\ta/b\tmain\t{branch}")
    }

    fn no_receipt(line: &str) -> bool {
        line.contains("ls-remote") && line.contains(&receipt_of(TREE))
    }

    #[test]
    fn a_receipt_gives_all_nine_checks_at_the_head() {
        let (told, reported) = judge("", |_, _| None);
        assert!(told.expect("an answer").starts_with("reported success"));
        assert_eq!(reported.len(), REPORTED.len() + 1);
        for name in REPORTED {
            let named = format!("name={name} ");
            assert!(reported.iter().any(|line| line.contains(&named)), "{name}");
        }
        let last = reported.last().expect("nine");
        assert!(last.contains(&format!("name={FAILED} ")), "{last}");
        for (at, line) in reported.iter().enumerate() {
            assert!(line.contains(&format!("head_sha={HEAD} ")), "{line}");
            let how = if at == 0 { WAITS } else { "conclusion=success" };
            assert!(line.contains(how), "{line}");
        }
    }

    #[test]
    fn a_confirmed_failure_is_reported_on_one_check_unless_a_receipt_exists() {
        let (_, reported) = judge("tests failed", |line, _| no_receipt(line).then(String::new));
        let [line] = reported.as_slice() else {
            panic!("one check: {reported:?}");
        };
        assert!(line.contains(&format!("name={FAILED} ")), "{line}");
        assert!(line.contains("conclusion=failure"), "{line}");
        assert!(line.contains("output[summary]=tests failed"), "{line}");

        let (told, _) = judge("tests failed", |_, _| None);
        assert!(told.expect("an answer").starts_with("reported success"));
    }

    #[test]
    fn nothing_is_reported_without_a_receipt_or_for_an_outdated_request() {
        let changes: [(&str, Change); 8] = [
            ("no receipt", |line, _| no_receipt(line).then(String::new)),
            ("only recorded", |line, _| {
                line.contains("/pulls/7 ")
                    .then(|| pull("open", HEAD, "a/b", "7-feature"))
            }),
            ("it is closed", |line, _| {
                line.contains("/pulls/7 ")
                    .then(|| pull("closed", HEAD, "a/b", "x"))
            }),
            ("it is open, at 5555", |line, _| {
                line.contains("/pulls/7 ")
                    .then(|| pull("open", MERGE, "a/b", "x"))
            }),
            ("main has moved", |line, _| {
                line.contains("refs/heads/main")
                    .then(|| format!("{MERGE}\trefs/heads/main"))
            }),
            // It is replaced while the check runs.
            ("it is open, at 5555", |line, looked| {
                (looked > 0 && line.contains("/pulls/7 "))
                    .then(|| pull("open", MERGE, "a/b", "receipt-proof/x"))
            }),
            ("no merge of this head", |line, _| {
                line.contains("refs/pull/7/merge").then(String::new)
            }),
            // GitHub's merge is of something that is not on main's own line.
            ("no merge of this head", |line, _| {
                line.contains("--format=%P")
                    .then(|| format!("{MERGE} {HEAD}"))
            }),
        ];
        for (expected, change) in changes {
            let (told, reported) = judge("", change);
            let told = told.expect("an answer");
            assert!(told.contains(expected), "{expected}: {told}");
            assert_eq!(reported, Vec::<String>::new(), "{expected}");
        }
    }

    /// The rows of the nine, given by run after run. Each has a suite, how it
    /// ended, and the one name that ended otherwise.
    fn nine(runs: &[(u64, &str, (&str, &str))]) -> String {
        let mut rows = Vec::new();
        for (suite, how, (other, otherwise)) in runs {
            for (at, name) in REPORTED.iter().enumerate() {
                let how = if name == other { otherwise } else { how };
                let status = if *how == "null" {
                    "queued"
                } else {
                    "completed"
                };
                rows.push(format!(
                    "{suite}{at}\t{suite}\tfalse\t{status}\t{how}\t{name}\n"
                ));
            }
        }
        rows.concat()
    }

    #[test]
    fn a_recorded_answer_is_compared_with_the_run_that_was_named() {
        let good = (1, "success", ("", ""));
        for (failure, rows, expected) in [
            ("", nine(&[good]), "CI agrees: all nine passed"),
            // Another run was queued, or failed, after the check was started.
            (
                "",
                nine(&[good, (2, "null", ("", ""))]),
                "CI agrees: all nine passed",
            ),
            (
                "",
                nine(&[good, (2, "failure", ("", ""))]),
                "CI agrees: all nine passed",
            ),
            (
                "",
                nine(&[(1, "success", ("lint", "skipped"))]),
                "CI agrees: all nine passed",
            ),
            (
                "",
                nine(&[(1, "success", ("lint", "failure"))]),
                "CI differs: all nine passed here, and in CI lint is failure",
            ),
            ("", nine(&[(1, "success", ("lint", "null"))]), "CI has not"),
            ("", nine(&[(2, "success", ("", ""))]), "CI has not"),
            ("", String::new(), "CI has not finished"),
            (
                "",
                "1\t1\tfalse\tcompleted\tsuccess\tlint\n".to_owned(),
                "CI has not",
            ),
            (
                "it broke",
                nine(&[good]),
                "CI differs: rust-coverage failed here, and in CI rust-coverage is success",
            ),
            (
                "it broke",
                nine(&[(1, "success", ("lint", "failure"))]),
                "CI differs: rust-coverage failed here, and in CI lint is failure, with no answer here, rust-coverage is success",
            ),
            (
                "it broke",
                nine(&[(1, "success", (FAILED, "failure"))]),
                "CI agrees: rust-coverage failed here, and in CI rust-coverage is failure",
            ),
        ] {
            let (told, reported) = judge_with(failure, move |line, _| match line {
                // The token of the workflow may not read the runs.
                _ if line.contains("/actions/") => panic!("{line}"),
                _ if line.contains("/check-runs?") => Some(rows.clone()),
                _ if line.contains("/pulls/7 ") => Some(pull("open", HEAD, "a/b", "7-feature")),
                _ if !failure.is_empty() && no_receipt(line) => Some(String::new()),
                _ => None,
            });
            let told = told.expect("an answer");
            assert!(told.starts_with("only recorded"), "{told}");
            assert!(told.contains(expected), "{expected}: {told}");
            assert_eq!(reported, Vec::<String>::new());
        }
    }

    #[test]
    fn a_run_by_hand_for_another_pull_request_or_from_a_fork_is_not_its_own() {
        for (other, own) in [
            ("pull_request\ttrue\t7\t7-feature", true),
            ("pull_request\ttrue\t\t7-feature", true),
            ("workflow_dispatch\ttrue\t7\t7-feature", false),
            ("pull_request\ttrue\t8\t7-feature", false),
            ("pull_request\ttrue\t\t8-feature", false),
            ("pull_request\tfalse\t\t7-feature", false),
        ] {
            let host = FakeHost::default();
            host.answers(move |_| {
                let first = "1\t11\t1\tcompleted\tpull_request\ttrue\t7\t7-feature";
                let text = format!("2\t12\t3\tqueued\t{other}\n{first}\n");
                Some((Some(0), text))
            });
            let git = Git::new(&host, Path::new("/clone"));
            let runs = runs_of_ci(&git, 7, HEAD, "7-feature").expect("the runs");
            let newest = newest(&runs).expect("a run");
            let found = (newest.suite, newest.attempt, newest.ended);
            let expected = if own { (12, 3, false) } else { (11, 1, true) };
            assert_eq!(found, expected, "{other}");
        }
    }

    #[test]
    fn githubs_merge_may_be_with_an_earlier_main() {
        let (told, reported) = judge("", |line, _| {
            line.contains("--format=%P")
                .then(|| format!("{OTHER} {HEAD}"))
        });
        assert!(told.expect("an answer").starts_with("reported success"));
        assert_eq!(reported.len(), REPORTED.len() + 1);
    }

    #[test]
    fn an_outdated_failure_is_not_reported() {
        let (told, reported) = judge("tests failed", |line, _| {
            line.contains("/pulls/7 ")
                .then(|| pull("open", MERGE, "a/b", "receipt-proof/x"))
        });
        assert!(told.expect("an answer").starts_with("outdated"));
        assert_eq!(reported, Vec::<String>::new());
    }

    #[test]
    fn a_fork_and_another_merge_than_gits_are_refused() {
        let changes: [(&str, Change); 2] = [
            ("only pull requests of this repository", |line, _| {
                line.contains("/pulls/7 ")
                    .then(|| pull("open", HEAD, "c/b", "receipt-proof/x"))
            }),
            ("differs from git's", |line, _| {
                line.contains("merge-tree").then(|| OTHER.to_owned())
            }),
        ];
        for (expected, change) in changes {
            let (told, reported) = judge("", change);
            let why = told.expect_err("a refusal");
            assert!(why.contains(expected), "{expected}: {why}");
            assert_eq!(reported, Vec::<String>::new());
        }
    }

    #[test]
    fn a_receipt_gives_the_checks_to_every_branch_once_main_says_so() {
        let (told, reported) = judge("", |line, _| match line {
            _ if line.contains("/pulls/7 ") => Some(pull("open", HEAD, "a/b", "7-feature")),
            _ if line.contains(&format!("show {BASE}:{GIVER}")) => Some("receipt".to_owned()),
            _ => None,
        });
        assert!(told.expect("an answer").starts_with("reported success"));
        assert_eq!(reported.len(), REPORTED.len() + 1);
    }

    /// What `recall` does about one open head, for which `main` has another
    /// validation unless `same`, and which holds `rows` of checks. GitHub puts
    /// a new check into suite 1, after it refused `refused` of them. Each is
    /// followed by a good one of somebody else, `rivals` times.
    fn recalled(
        same: bool,
        branch: &'static str,
        rows: String,
        (refused, rivals): (usize, usize),
    ) -> (Result<(), String>, Vec<String>) {
        let host = FakeHost::default();
        let refusals = Cell::new(refused);
        let rivals = Cell::new(rivals);
        let rows = RefCell::new(rows);
        host.answers(move |line| {
            let text = match line {
                _ if line.contains("/pulls?state=open") => format!("7\t{HEAD}\t{branch}\n"),
                _ if line.contains("refs/heads/main") => format!("{BASE}\trefs/heads/main"),
                _ if line.contains("diff --quiet") && !same => {
                    return Some((Some(1), String::new()));
                }
                _ if line.contains(&format!(":{GIVER}")) => "ci".to_owned(),
                _ if line.contains(GIVER) => "a file".to_owned(),
                _ if line.contains("/check-runs?") => rows.borrow().clone(),
                _ if line.contains("check-runs -f") && refusals.get() > 0 => {
                    refusals.set(refusals.get() - 1);
                    return Some((Some(1), "no answer".to_owned()));
                }
                _ if line.contains("check-runs -f") => {
                    let mut rows = rows.borrow_mut();
                    let id = 1_000 + rows.len();
                    let waits = format!("{id}\t1\ttrue\tqueued\tnull\t{FAILED}\n");
                    rows.push_str(&waits);
                    if rivals.get() > 0 {
                        rivals.set(rivals.get() - 1);
                        let id = id + 1;
                        let rival = format!("{id}\t1\ttrue\tcompleted\tsuccess\t{FAILED}\n");
                        rows.push_str(&rival);
                    }
                    "1".to_owned()
                }
                _ if line.contains("^{tree}") || line.contains("merge-tree") => TREE.to_owned(),
                _ if line.contains("--format=%P") => BASE.to_owned(),
                _ => String::new(),
            };
            Some((Some(0), text))
        });
        let told = recall(&host, Path::new("/clone"));
        let asked = host.asked.borrow();
        let given = asked.iter().filter(|line| line.contains("check-runs -f"));
        (told, given.cloned().collect())
    }

    #[test]
    fn good_checks_wait_again_once_main_has_another_validation() {
        let good = || nine(&[(1, "success", ("", ""))]);
        let (told, given) = recalled(false, PROOF_HEADS, good(), (0, 0));
        assert_eq!(told, Ok(()));
        let [line] = given.as_slice() else {
            panic!("one check: {given:?}");
        };
        assert!(line.contains(&format!("name={FAILED} ")), "{line}");
        assert!(line.contains(&format!("head_sha={HEAD} ")), "{line}");
        assert!(line.contains("status=queued"), "{line}");
        assert!(!line.contains("conclusion"), "{line}");

        // One that was skipped lets a pull request merge too.
        let skipped = nine(&[(1, "skipped", ("", ""))]);
        assert_eq!(recalled(false, PROOF_HEADS, skipped, (0, 0)).1.len(), 1);
        for (same, branch, rows) in [
            (true, PROOF_HEADS, good()),
            // CI's own jobs give them there.
            (false, "7-feature", good()),
            (false, PROOF_HEADS, String::new()),
            (
                false,
                PROOF_HEADS,
                nine(&[(1, "success", (FAILED, "null"))]),
            ),
            (
                false,
                PROOF_HEADS,
                nine(&[(1, "success", (FAILED, "failure"))]),
            ),
            // An earlier run had a good one, and the newest waits.
            (
                false,
                PROOF_HEADS,
                nine(&[(1, "success", ("", "")), (2, "null", ("", ""))]),
            ),
            // The newest has no such check yet.
            (
                false,
                PROOF_HEADS,
                good() + "99\t2\tfalse\tqueued\tnull\tgitleaks\n",
            ),
        ] {
            let (told, given) = recalled(same, branch, rows.clone(), (0, 0));
            assert_eq!(told, Ok(()));
            assert_eq!(given, Vec::<String>::new(), "{same} {branch} {rows}");
        }

        // A receipt gave them before main went back to CI's own jobs.
        let by_receipt = good().replace("\tfalse\t", "\ttrue\t");
        assert_eq!(recalled(false, "7-feature", by_receipt, (0, 0)).1.len(), 1);
    }

    #[test]
    fn checks_that_can_not_be_taken_back_are_tried_again_and_then_named() {
        let good = || nine(&[(1, "success", ("", ""))]);
        let (told, given) = recalled(false, PROOF_HEADS, good(), (2, 0));
        assert_eq!((told, given.len()), (Ok(()), 3));

        let (told, given) = recalled(false, PROOF_HEADS, good(), (0, 2));
        assert_eq!((told, given.len()), (Ok(()), 3));

        let later = nine(&[(1, "success", ("", "")), (2, "success", ("", ""))]);
        for (rows, ends, expected) in [
            (good(), (3, 0), "no answer"),
            (good(), (0, 3), "still good"),
            (later, (0, 0), "still good"),
        ] {
            let (told, _) = recalled(false, PROOF_HEADS, rows, ends);
            let why = told.expect_err("a head that can merge");
            assert!(why.contains("#7") && why.contains(expected), "{why}");
        }
    }

    #[test]
    fn the_last_check_is_good_only_while_main_is_known_to_accept_the_head() {
        const ALL: usize = REPORTED.len() + 1;
        let (waits, good, back) = ("w", "ws", "wsw");
        // The tip of main after so many checks, if it can be read, whether it
        // has another validation, which check gets no answer though GitHub took
        // it, and what becomes of the last one.
        let mut cases = vec![
            (BASE, 1, true, 0, good),
            (OTHER, 1, false, 0, good),
            (OTHER, 1, true, 0, waits),
            ("", 1, false, 0, waits),
            (OTHER, ALL, true, 0, back),
            ("", ALL, false, 0, back),
            (BASE, 1, false, ALL, back),
        ];
        cases.extend((1..ALL).map(|lost| (BASE, 1, false, lost, waits)));
        for (tip, moves, other, lost, expected) in cases {
            let posts = Cell::new(0);
            let host = FakeHost::default();
            host.answers(move |line| {
                let moved = posts.get() >= moves;
                let text = match line {
                    _ if line.contains("/pulls/7 ") => pull("open", HEAD, "a/b", "receipt-proof/x"),
                    _ if line.contains("refs/heads/main") => {
                        format!("{}\trefs/heads/main", if moved { tip } else { BASE })
                    }
                    _ if line.contains("diff --quiet") && moved && other => {
                        return Some((Some(1), String::new()));
                    }
                    _ if line.contains("refs/pull/7/merge") => {
                        format!("{MERGE}\trefs/pull/7/merge")
                    }
                    _ if line.contains("ls-remote") => format!("{HEAD}\t{}", receipt_of(TREE)),
                    _ if line.contains("check-runs -f") => {
                        posts.set(posts.get() + 1);
                        if posts.get() == lost {
                            return Some((Some(1), "the line dropped".to_owned()));
                        }
                        "1".to_owned()
                    }
                    _ if line.contains("--format=%P") => format!("{BASE} {HEAD}"),
                    _ if line.contains("--first-parent") => BASE.to_owned(),
                    _ if line.contains("^{tree}") || line.contains("merge-tree") => TREE.to_owned(),
                    _ => String::new(),
                };
                Some((Some(0), text))
            });
            let asked = Asked {
                number: 7,
                head: HEAD.to_owned(),
                base: BASE.to_owned(),
            };
            let told = answer(&host, Path::new("/clone"), &asked, "", None);
            let last: String = host
                .asked
                .borrow()
                .iter()
                .filter(|line| line.contains(&format!("name={FAILED} ")))
                .map(|line| if line.contains(WAITS) { 'w' } else { 's' })
                .collect();
            let case = format!("{tip} {moves} {other} {lost}: {told:?}");
            assert_eq!(last, expected, "{case}");
            let success = told.is_ok_and(|told| told.starts_with("reported success"));
            assert_eq!(success, expected == good, "{case}");
        }
    }

    #[test]
    fn a_start_names_the_tip_of_main_and_cuts_a_long_reason() {
        let host = FakeHost::default();
        host.answers(|line| {
            line.contains("ls-remote")
                .then(|| (Some(0), format!("{BASE}\trefs/heads/main")))
        });
        let git = Git::new(&host, Path::new("/clone"));
        start(&git, 7, HEAD, &"é".repeat(REASON + 1), Some(5)).expect("started");
        let asked = host.asked.borrow();
        let line = asked.last().expect("a call");
        assert!(line.starts_with("gh workflow run receipt-check.yaml --ref main -f pr=7"));
        assert!(line.contains(&format!("base={BASE}")), "{line}");
        assert_eq!(line.matches('é').count(), REASON);
        assert!(line.ends_with(" -f suite=5"), "{line}");
    }

    #[test]
    fn a_request_names_full_commits() {
        let words = |head: &str| ["7".to_owned(), head.to_owned(), BASE.to_owned()];
        assert!(Asked::parse(&words(HEAD)).is_ok());
        assert!(Asked::parse(&words("--upload-pack=x")).is_err());
        assert!(Asked::parse(&words(HEAD)[..2]).is_err());
    }
}
