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

/// Whether GitHub's own merge of the exact two has the tree that git makes.
fn github_agrees(host: &dyn Host, git: &Git, asked: &Asked) -> Result<bool, String> {
    let name = format!("refs/pull/{}/merge", asked.number);
    for _ in 0..LOOKS {
        if let Some(merge) = git.remote_ref(&name)? {
            git.fetch(&[&merge])?;
            if git.parents(&merge)? == [asked.base.as_str(), asked.head.as_str()] {
                let tree = git.tree(&merge)?;
                return match git.merged(&asked.base, &asked.head)? {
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
