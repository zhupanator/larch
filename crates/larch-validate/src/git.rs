//! The checkout, the commits a push would add, and the receipts.

use std::path::{Path, PathBuf};

use crate::host::{Host, Step};
use crate::pins::{CONTRACT, MAIN, RECEIPT_KEEP_S, RECEIPT_REMOVALS, RECEIPTS, REMOTE};

pub struct Git<'a> {
    pub host: &'a dyn Host,
    pub root: PathBuf,
}

/// A clean checkout, by the commit and the tree it is at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Checkout {
    pub commit: String,
    pub tree: String,
}

/// Whether `text` is one full object id, and so nothing that git reads as an
/// option or a range.
fn is_id(text: &str) -> bool {
    matches!(text.len(), 40 | 64) && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub fn receipt_of(tree: &str) -> String {
    format!("{RECEIPTS}/{CONTRACT}/{tree}")
}

impl<'a> Git<'a> {
    pub fn new(host: &'a dyn Host, root: &Path) -> Self {
        Self {
            host,
            root: root.to_owned(),
        }
    }

    fn ask(&self, program: &str, arguments: &[&str]) -> Result<(bool, String), String> {
        let mut argv = vec![program];
        argv.extend_from_slice(arguments);
        let mut step = Step::new(program, &self.root, &argv);
        step.env
            .push(("GIT_TERMINAL_PROMPT".to_owned(), "0".to_owned()));
        self.host.capture(&step)
    }

    fn git(&self, arguments: &[&str]) -> Result<String, String> {
        match self.ask("git", arguments)? {
            (true, text) => Ok(text.trim_end().to_owned()),
            (false, text) => Err(format!("git {} failed: {}", arguments[0], text.trim())),
        }
    }

    fn id(&self, name: &str) -> Result<String, String> {
        let id = self.git(&["rev-parse", "--verify", "--end-of-options", name])?;
        if is_id(&id) {
            Ok(id)
        } else {
            Err(format!("git gave no object id for {name}: {id}"))
        }
    }

    pub fn head(&self) -> Result<String, String> {
        self.id("HEAD^{commit}")
    }

    /// The commit and tree, refused unless they are all that the checkout has.
    pub fn checkout(&self) -> Result<Checkout, String> {
        let changes = self.git(&["status", "--porcelain", "--untracked-files=normal"])?;
        if !changes.is_empty() {
            return Err(format!(
                "the checkout has changes that no commit holds; commit or remove them:\n{changes}"
            ));
        }
        Ok(Checkout {
            commit: self.head()?,
            tree: self.id("HEAD^{tree}")?,
        })
    }

    pub fn remote_url(&self) -> Result<String, String> {
        self.git(&["remote", "get-url", REMOTE])
    }

    /// Where the commits that a push would add begin. It needs no fetch: an
    /// old `origin/main` only makes the range longer.
    pub fn base(&self) -> Result<String, String> {
        self.git(&["merge-base", MAIN, "HEAD"])
    }

    /// The files that differ from the base, with those in no commit yet.
    pub fn changed(&self) -> Result<Vec<String>, String> {
        let base = self.base()?;
        let changed = self.git(&["diff", "--name-only", "--no-renames", &base])?;
        let new = self.git(&["ls-files", "--others", "--exclude-standard"])?;
        Ok(changed
            .lines()
            .chain(new.lines())
            .map(ToOwned::to_owned)
            .collect())
    }

    fn listed(&self, pattern: &str) -> Result<Vec<(String, String)>, String> {
        let text = self.git(&["ls-remote", REMOTE, pattern])?;
        Ok(text
            .lines()
            .filter_map(|line| line.split_once('\t'))
            .filter(|(id, _)| is_id(id))
            .map(|(id, name)| (id.to_owned(), name.to_owned()))
            .collect())
    }

    /// The commit whose receipt covers this tree, once its tree was compared.
    pub fn receipt(&self, tree: &str) -> Result<Option<String>, String> {
        let name = receipt_of(tree);
        let Some((commit, _)) = self.listed(&name)?.into_iter().next() else {
            return Ok(None);
        };
        let of_commit = format!("{commit}^{{tree}}");
        if self.id(&of_commit).is_err() {
            self.git(&[
                "fetch",
                "--quiet",
                "--no-tags",
                "--no-write-fetch-head",
                REMOTE,
                &name,
            ])?;
        }
        if self.id(&of_commit)? == tree {
            return Ok(Some(commit));
        }
        Err(format!(
            "the receipt {name} names a commit with another tree; delete it"
        ))
    }

    /// Push the receipt and read it back. An earlier one for this tree stays.
    pub fn publish(&self, checkout: &Checkout) -> Result<String, String> {
        if let Some(commit) = self.receipt(&checkout.tree)? {
            return Ok(commit);
        }
        let name = receipt_of(&checkout.tree);
        let pushed = self.git(&[
            "push",
            "--quiet",
            "--no-verify",
            REMOTE,
            &format!("{}:{name}", checkout.commit),
        ]);
        // Another clone may have pushed one meanwhile, so what counts is what
        // the remote now has.
        self.receipt(&checkout.tree)?.ok_or_else(|| {
            pushed
                .err()
                .unwrap_or_else(|| format!("{name} was pushed, but the remote does not list it"))
        })
    }

    /// Remove receipts that are old and that no open pull request builds on.
    /// Returns how many. Without a full list of open ones it removes none.
    pub fn prune(&self, keep: &Checkout) -> Result<usize, String> {
        const MOST: usize = 1_000;
        let limit = MOST.to_string();
        let (passed, open) = self.ask(
            "gh",
            &[
                "pr",
                "list",
                "--state",
                "open",
                "--limit",
                &limit,
                "--json",
                "headRefOid",
                "--jq",
                ".[].headRefOid",
            ],
        )?;
        let heads: Vec<&str> = open.lines().collect();
        if !passed || heads.len() >= MOST || !heads.iter().all(|head| is_id(head)) {
            return Err(format!(
                "no full list of open pull requests: {}",
                open.trim()
            ));
        }
        let receipts = self.listed(&format!("{RECEIPTS}/*"))?;
        let mut fetch = vec![
            "fetch",
            "--quiet",
            "--no-tags",
            "--no-write-fetch-head",
            REMOTE,
        ];
        fetch.extend(heads.iter().copied());
        fetch.extend(receipts.iter().map(|(commit, _)| commit.as_str()));
        self.git(&fetch)?;
        let mut old = Vec::new();
        for (commit, name) in &receipts {
            let date = self.git(&["show", "--no-patch", "--format=%ct", commit])?;
            let date: u64 = date.parse().map_err(|_| format!("no date of {commit}"))?;
            if *commit != keep.commit
                && *name != receipt_of(&keep.tree)
                && date + RECEIPT_KEEP_S < self.host.now()
                && !self.is_built_on(commit, &heads)?
            {
                old.push(format!("--force-with-lease={name}:{commit}"));
                old.push(format!(":{name}"));
            }
            if old.len() >= 2 * RECEIPT_REMOVALS {
                break;
            }
        }
        if old.is_empty() {
            return Ok(0);
        }
        let mut push = vec!["push", "--quiet", "--no-verify"];
        push.extend(
            old.iter()
                .filter(|word| word.starts_with("--"))
                .map(String::as_str),
        );
        push.push(REMOTE);
        push.extend(
            old.iter()
                .filter(|word| word.starts_with(':'))
                .map(String::as_str),
        );
        self.git(&push)?;
        Ok(old.len() / 2)
    }

    /// Whether one of the commits is `commit` or comes after it.
    fn is_built_on(&self, commit: &str, heads: &[&str]) -> Result<bool, String> {
        if heads.is_empty() {
            return Ok(false);
        }
        let mut arguments = vec!["rev-list", "--max-count=1", commit, "--not"];
        arguments.extend_from_slice(heads);
        Ok(self.git(&arguments)?.is_empty())
    }
}
