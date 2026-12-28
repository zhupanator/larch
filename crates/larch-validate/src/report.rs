//! The check of a receipt, which `.github/workflows/receipt-check.yaml` runs on
//! `main`, and the call that starts it.

use std::path::Path;
use std::time::Duration;

use crate::covered::{Answer, covered};
use crate::git::{Git, is_id};
use crate::host::Host;
use crate::pins::{FAILED, REPORTED, REPORTED_HEADS};

const WORKFLOW: &str = "receipt-check.yaml";
const MAIN_REF: &str = "refs/heads/main";
/// How often to look for the merge that GitHub makes in the background.
const LOOKS: u32 = 10;
/// The longest reason of a failure, in characters.
pub const REASON: usize = 20_000;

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

/// The pull request as GitHub has it now.
struct Now {
    draft: bool,
    branch: String,
}

pub fn gh(git: &Git, arguments: &[&str]) -> Result<String, String> {
    match git.ask("gh", arguments)? {
        (Some(0), text) => Ok(text.trim_end().to_owned()),
        (_, text) => Err(format!("gh {} failed: {}", arguments[0], text.trim())),
    }
}

/// The pull request, or why the request is outdated. A fork is an error.
fn look(git: &Git, asked: &Asked) -> Result<Result<Now, String>, String> {
    let path = format!("repos/{{owner}}/{{repo}}/pulls/{}", asked.number);
    let fields = "[.state,.draft,.head.sha,.head.repo.full_name,.base.repo.full_name,.base.ref,.head.ref]|map(tostring)|join(\"\\t\")";
    let text = gh(git, &["api", &path, "--jq", fields])?;
    let words: Vec<&str> = text.split('\t').collect();
    let [state, draft, head, from, to, target, branch] = words.as_slice() else {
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
    Ok(Ok(Now {
        draft: *draft == "true",
        branch: (*branch).to_owned(),
    }))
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

/// Check one request and report the answer. `RECEIPT_FAILURE` holds the reason
/// of a validation that was confirmed to fail.
pub fn check(host: &dyn Host, root: &Path, words: &[String]) -> Result<(), String> {
    let failure = std::env::var("RECEIPT_FAILURE").unwrap_or_default();
    println!("{}", answer(host, root, &Asked::parse(words)?, &failure)?);
    Ok(())
}

fn answer(host: &dyn Host, root: &Path, asked: &Asked, failure: &str) -> Result<String, String> {
    let git = Git::new(host, root);
    let outdated = |why: &str| Ok(format!("outdated, nothing reported: {why}"));
    let now = match look(&git, asked)? {
        Ok(now) => now,
        Err(why) => return outdated(&why),
    };
    git.fetch(&[&asked.base, &asked.head])?;
    if !github_agrees(host, &git, asked)? {
        return outdated("GitHub has no merge of this head and base");
    }
    let (conclusion, names, why) = match (
        covered(&git, &asked.head, &asked.base, now.draft)?,
        failure.trim(),
    ) {
        (Answer::Covered(why), _) => ("success", &REPORTED[..], why),
        (Answer::Missing(_), failure) if !failure.is_empty() => {
            ("failure", &[FAILED][..], failure.to_owned())
        }
        (Answer::Conflict, _) => return outdated("it conflicts with main"),
        (Answer::Missing(why) | Answer::Outdated(why), _) => {
            return Ok(format!("no receipt, nothing reported: {why}"));
        }
    };
    // Another push can have come meanwhile.
    if let Err(why) = look(&git, asked)? {
        return outdated(&why);
    }
    if !now.branch.starts_with(REPORTED_HEADS) {
        return Ok(format!("only recorded: {conclusion}: {why}"));
    }
    for name in names {
        gh(
            &git,
            &[
                "api",
                "repos/{owner}/{repo}/check-runs",
                "-f",
                &format!("name={name}"),
                "-f",
                &format!("head_sha={}", asked.head),
                "-f",
                "status=completed",
                "-f",
                &format!("conclusion={conclusion}"),
                "-f",
                &format!("output[title]=make validate: {conclusion}"),
                "-f",
                &format!("output[summary]={why}"),
                "--jq",
                ".id",
            ],
        )?;
    }
    Ok(format!("reported {conclusion}: {why}"))
}

/// Start the check for a pull request, with a reason when its code failed.
pub fn start(git: &Git, number: u64, head: &str, failure: &str) -> Result<(), String> {
    let base = git
        .remote_ref(MAIN_REF)?
        .ok_or("the remote has no main branch")?;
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
        ],
    )
    .map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::FakeHost;
    use crate::git::receipt_of;
    use std::cell::Cell;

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
        let told = answer(&host, Path::new("/clone"), &asked, failure);
        let reported = host
            .asked
            .borrow()
            .iter()
            .filter(|line| line.contains("check-runs"))
            .cloned()
            .collect();
        (told, reported)
    }

    fn pull(state: &str, head: &str, from: &str, branch: &str) -> String {
        format!("{state}\tfalse\t{head}\t{from}\ta/b\tmain\t{branch}")
    }

    fn no_receipt(line: &str) -> bool {
        line.contains("ls-remote") && line.contains(&receipt_of(TREE))
    }

    #[test]
    fn a_receipt_gives_all_nine_checks_at_the_head() {
        let (told, reported) = judge("", |_, _| None);
        assert!(told.expect("an answer").starts_with("reported success"));
        assert_eq!(reported.len(), REPORTED.len());
        for (line, name) in reported.iter().zip(REPORTED) {
            assert!(line.contains(&format!("name={name} ")), "{line}");
            assert!(line.contains(&format!("head_sha={HEAD} ")), "{line}");
            assert!(line.contains("conclusion=success"), "{line}");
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

    #[test]
    fn githubs_merge_may_be_with_an_earlier_main() {
        let (told, reported) = judge("", |line, _| {
            line.contains("--format=%P")
                .then(|| format!("{OTHER} {HEAD}"))
        });
        assert!(told.expect("an answer").starts_with("reported success"));
        assert_eq!(reported.len(), REPORTED.len());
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
    fn a_start_names_the_tip_of_main_and_cuts_a_long_reason() {
        let host = FakeHost::default();
        host.answers(|line| {
            line.contains("ls-remote")
                .then(|| (Some(0), format!("{BASE}\trefs/heads/main")))
        });
        let git = Git::new(&host, Path::new("/clone"));
        start(&git, 7, HEAD, &"é".repeat(REASON + 1)).expect("started");
        let asked = host.asked.borrow();
        let line = asked.last().expect("a call");
        assert!(line.starts_with("gh workflow run receipt-check.yaml --ref main -f pr=7"));
        assert!(line.contains(&format!("base={BASE}")), "{line}");
        assert_eq!(line.matches('é').count(), REASON);
    }

    #[test]
    fn a_request_names_full_commits() {
        let words = |head: &str| ["7".to_owned(), head.to_owned(), BASE.to_owned()];
        assert!(Asked::parse(&words(HEAD)).is_ok());
        assert!(Asked::parse(&words("--upload-pack=x")).is_err());
        assert!(Asked::parse(&words(HEAD)[..2]).is_err());
    }
}
