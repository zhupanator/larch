//! The checkout, the commits a push would add, and the receipts.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::host::{Host, Step};
use crate::pins::{CONTRACT, MAIN, RECEIPT_KEEP_S, RECEIPT_REMOVALS, RECEIPTS, REMOTE};
use crate::sets::Tests;

pub struct Git<'a> {
    pub host: &'a dyn Host,
    pub root: PathBuf,
}

/// Commits and the names under which the remote has them.
type Listed = Vec<(String, String)>;

/// A clean checkout, by the commit and the tree it is at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Checkout {
    pub commit: String,
    pub tree: String,
}

/// Whether `text` is one full object id, and so nothing that git reads as an
/// option or a range.
pub fn is_id(text: &str) -> bool {
    matches!(text.len(), 40 | 64) && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// The receipt of a run of these tests.
pub fn receipt_of(tree: &str, tests: Tests) -> String {
    format!("{RECEIPTS}/{CONTRACT}-{}/{tree}", tests.name())
}

impl<'a> Git<'a> {
    pub fn new(host: &'a dyn Host, root: &Path) -> Self {
        Self {
            host,
            root: root.to_owned(),
        }
    }

    pub fn ask(&self, program: &str, arguments: &[&str]) -> Result<(Option<i32>, String), String> {
        self.host.capture(&self.step(program, arguments)?)
    }

    fn step(&self, program: &str, arguments: &[&str]) -> Result<Step, String> {
        let mut argv = vec![program];
        argv.extend_from_slice(arguments);
        let mut step = Step::new(program, &self.root, &argv);
        let asks_remote =
            program == "git" && ["clone", "fetch", "ls-remote", "push"].contains(&arguments[0]);
        step.signs_in = asks_remote || program == "gh";
        step.env
            .push(("GIT_TERMINAL_PROMPT".to_owned(), "0".to_owned()));
        if asks_remote {
            // The variable would replace the ssh that git is configured to use.
            let configured = self.search(&["config", "--get", "core.sshCommand"])?;
            if configured.trim().is_empty() {
                let ssh = "ssh -o BatchMode=yes".to_owned();
                step.env.push(("GIT_SSH_COMMAND".to_owned(), ssh));
            }
        }
        Ok(step)
    }

    pub fn git(&self, arguments: &[&str]) -> Result<String, String> {
        match self.ask("git", arguments)? {
            (Some(0), text) => Ok(text.trim_end().to_owned()),
            (_, text) => Err(format!("git {} failed: {}", arguments[0], text.trim())),
        }
    }

    /// What git finds, which may be nothing. Git says so with exit code 1 and no
    /// word, and any other failure leaves open what there is to find.
    fn search(&self, arguments: &[&str]) -> Result<String, String> {
        match self.ask("git", arguments)? {
            (Some(0), text) => Ok(text),
            (Some(1), text) if text.is_empty() => Ok(text),
            (code, text) => Err(format!(
                "git {} failed with {}: {}",
                arguments[0],
                code.map_or_else(|| "a signal".to_owned(), |code| format!("exit code {code}")),
                text.trim()
            )),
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

    /// Whether a commit has a file or directory.
    pub fn has(&self, commit: &str, path: &str) -> Result<bool, String> {
        Ok(!self.git(&["ls-tree", commit, "--", path])?.is_empty())
    }

    /// What a file of a commit or tree holds, if it is there.
    pub fn file(&self, tree: &str, path: &str) -> Result<Option<String>, String> {
        if !self.has(tree, path)? {
            return Ok(None);
        }
        self.git(&["show", &format!("{tree}:{path}")]).map(Some)
    }

    pub fn tree(&self, commit: &str) -> Result<String, String> {
        self.id(&format!("{commit}^{{tree}}"))
    }

    /// The tree that git makes of merging two commits, none on a conflict.
    pub fn merged(&self, ours: &str, theirs: &str) -> Result<Option<String>, String> {
        let (code, text) = self.ask(
            "git",
            &["merge-tree", "--write-tree", "--no-messages", ours, theirs],
        )?;
        let tree = text.lines().next().unwrap_or_default();
        match code {
            Some(0) if is_id(tree) => Ok(Some(tree.to_owned())),
            Some(1) if is_id(tree) => Ok(None),
            _ => Err(format!("git merge-tree failed: {}", text.trim())),
        }
    }

    pub fn parents(&self, commit: &str) -> Result<Vec<String>, String> {
        let text = self.git(&["show", "--no-patch", "--format=%P", commit])?;
        Ok(text.split_whitespace().map(ToOwned::to_owned).collect())
    }

    /// Whether `commit` is `tip` or one that its first parents lead back to.
    pub fn is_on_line_of(&self, commit: &str, tip: &str) -> Result<bool, String> {
        let line = self.git(&["rev-list", "--first-parent", tip])?;
        Ok(line.lines().any(|one| one == commit))
    }

    /// Whether two commits or trees differ in one of the paths.
    pub fn differs(&self, one: &str, other: &str, paths: &[&str]) -> Result<bool, String> {
        let mut arguments = vec!["diff", "--quiet", one, other, "--"];
        arguments.extend_from_slice(paths);
        match self.ask("git", &arguments)? {
            (Some(0), _) => Ok(false),
            (Some(1), _) => Ok(true),
            (_, text) => Err(format!("git diff failed: {}", text.trim())),
        }
    }

    /// Whether the files differ from those of main at the last fetch.
    pub fn differs_from_main(&self, paths: &[&str]) -> Result<bool, String> {
        let differ = self.git(&[&["diff", "--name-only", MAIN, "--"], paths].concat())?;
        Ok(!differ.is_empty())
    }

    pub fn fetch(&self, what: &[&str]) -> Result<(), String> {
        let mut arguments = vec!["fetch", "--quiet", "--no-tags", "--no-write-fetch-head"];
        arguments.push(REMOTE);
        arguments.extend_from_slice(what);
        self.git(&arguments).map(drop)
    }

    /// The commit that a ref of the remote names now, if there is one.
    pub fn remote_ref(&self, name: &str) -> Result<Option<String>, String> {
        let found = self
            .listed(&[name])?
            .into_iter()
            .find(|(_, one)| one == name);
        Ok(found.map(|(commit, _)| commit))
    }

    /// How far main is ahead, and which of the crates changed here it has changed since. It
    /// asks the remote for a short time whether there is more to fetch.
    pub fn behind(&self) -> Result<Option<String>, String> {
        let ahead = self.git(&["rev-list", "--count", &format!("HEAD..{MAIN}")])?;
        let changed = self.git(&["diff", "--name-only", &format!("HEAD...{MAIN}")])?;
        let krate = |path: &str| {
            let (name, _) = path.strip_prefix("crates/")?.split_once('/')?;
            Some(name.to_owned())
        };
        let of: BTreeSet<String> = self
            .changed()?
            .iter()
            .filter_map(|path| krate(path))
            .collect();
        let mut in_both: BTreeSet<String> = changed.lines().filter_map(krate).collect();
        in_both.retain(|name| of.contains(name));
        let mut asks = self.step("git", &["ls-remote", REMOTE, "refs/heads/main"])?;
        asks.within = Some(Duration::from_secs(5));
        let known = self.id(MAIN)?;
        let answer = self.host.capture(&asks);
        let moved = matches!(&answer, Ok((Some(0), now)) if !now.starts_with(&known));
        let since = if moved {
            ", and more since your last fetch"
        } else {
            ""
        };
        Ok(match (ahead.as_str(), in_both.is_empty()) {
            ("0", _) if moved => {
                Some("main has moved on since your last fetch: fetch it".to_owned())
            }
            ("0", _) => None,
            (_, true) => Some(format!(
                "main is {ahead} commits ahead, in other crates{since}"
            )),
            (_, false) => {
                let in_both: Vec<String> = in_both.into_iter().collect();
                let in_both = in_both.join(" and ");
                Some(format!(
                    "main is {ahead} commits ahead, in {in_both} too{since}. Merge main first: CI checks what comes of both"
                ))
            }
        })
    }

    pub fn head(&self) -> Result<String, String> {
        self.id("HEAD^{commit}")
    }

    /// What the checkout has that no commit holds.
    pub fn changes(&self) -> Result<String, String> {
        self.git(&["status", "--porcelain", "--untracked-files=normal"])
    }

    /// The branch of the checkout, or nothing if it is on none.
    pub fn branch(&self) -> Result<String, String> {
        let name = self.search(&["symbolic-ref", "--quiet", "HEAD"])?;
        Ok(name.trim_end_matches('\n').to_owned())
    }

    /// The commit and tree, refused unless they are all that the checkout has.
    pub fn checkout(&self) -> Result<Checkout, String> {
        let changes = self.changes()?;
        if !changes.is_empty() {
            return Err(format!(
                "the checkout has changes that no commit holds; commit or remove them:\n{changes}"
            ));
        }
        self.at()
    }

    /// The commit and tree that the checkout is at, whatever else it has.
    pub fn at(&self) -> Result<Checkout, String> {
        Ok(Checkout {
            commit: self.head()?,
            tree: self.id("HEAD^{tree}")?,
        })
    }

    /// The files that git follows here.
    pub fn files(&self) -> Result<Vec<String>, String> {
        let files = self.git(&["ls-files", "-z"])?;
        let names = files.split_terminator('\0');
        Ok(names.map(ToOwned::to_owned).collect())
    }

    /// Where the commits that a push of `head` would add begin. It needs no fetch: an
    /// old `origin/main` only makes the range longer.
    pub fn base(&self, head: &str) -> Result<String, String> {
        self.git(&["merge-base", MAIN, head])
    }

    /// The files that differ from the base, with those in no commit yet.
    pub fn changed(&self) -> Result<Vec<String>, String> {
        let base = self.base("HEAD")?;
        let changed = self.git(&["diff", "--name-only", "--no-renames", &base])?;
        let new = self.git(&["ls-files", "--others", "--exclude-standard"])?;
        Ok(changed
            .lines()
            .chain(new.lines())
            .map(ToOwned::to_owned)
            .collect())
    }

    /// Where the Rust files of the packages name one of the files `names`: the
    /// Rust file, and what it names.
    pub fn named(&self, names: &[&str]) -> Result<Vec<(String, String)>, String> {
        let mut arguments = vec![
            "grep",
            // Git refuses the two together, and a user's settings can ask for both.
            "--no-recurse-submodules",
            "--untracked",
            "--fixed-strings",
            "--only-matching",
            "--null",
            "--no-color",
            "--no-line-number",
            "--no-column",
        ];
        arguments.extend(names.iter().flat_map(|name| ["-e", *name]));
        arguments.extend(["--", "crates/*.rs"]);
        Ok(self
            .search(&arguments)?
            .lines()
            .filter_map(|line| line.split_once('\0'))
            .map(|(file, name)| (file.to_owned(), name.to_owned()))
            .collect())
    }

    fn listed(&self, patterns: &[&str]) -> Result<Listed, String> {
        let text = self.git(&[&["ls-remote", REMOTE], patterns].concat())?;
        Ok(text
            .lines()
            .filter_map(|line| line.split_once('\t'))
            .filter(|(id, _)| is_id(id))
            .map(|(id, name)| (id.to_owned(), name.to_owned()))
            .collect())
    }

    /// The names of the receipts that would do for `tree`, and what the remote has.
    fn receipts(&self, tree: &str, tests: Tests) -> Result<(Vec<String>, Listed), String> {
        let names = Tests::EACH.into_iter().filter(|one| *one >= tests);
        let names: Vec<String> = names.map(|given| receipt_of(tree, given)).collect();
        let asked: Vec<&str> = names.iter().map(String::as_str).collect();
        // Each question to the remote takes most of a second.
        let listed = self.listed(&asked)?;
        Ok((names, listed))
    }

    /// Whether this very commit has a receipt, and not only one with the same files.
    pub fn has_own_receipt(&self, at: &Checkout, tests: Tests) -> Result<bool, String> {
        let (names, listed) = self.receipts(&at.tree, tests)?;
        let own = |(commit, name): &(String, String)| *commit == at.commit && names.contains(name);
        Ok(listed.iter().any(own))
    }

    /// The commit whose receipt covers this tree with these tests, once its tree was
    /// compared. One of all tests does too.
    pub fn receipt(&self, tree: &str, tests: Tests) -> Result<Option<String>, String> {
        let (names, listed) = self.receipts(tree, tests)?;
        // A pattern also finds a branch whose name ends like it. The order of the
        // remote's answer means nothing.
        let given = |name: &String| listed.iter().find(|(_, one)| one == name);
        let Some((commit, name)) = names.iter().find_map(given) else {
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
                name,
            ])?;
        }
        if self.id(&of_commit)? == tree {
            return Ok(Some(commit.clone()));
        }
        Err(format!(
            "the receipt {name} names a commit with another tree; delete it"
        ))
    }

    /// Push the receipt and read it back. An earlier one for this tree stays.
    pub fn publish(&self, checkout: &Checkout, tests: Tests) -> Result<String, String> {
        if let Some(commit) = self.receipt(&checkout.tree, tests)? {
            return Ok(commit);
        }
        let name = receipt_of(&checkout.tree, tests);
        let pushed = self.git(&[
            "push",
            "--quiet",
            "--no-verify",
            REMOTE,
            &format!("{}:{name}", checkout.commit),
        ]);
        // Another clone may have pushed one meanwhile, so what counts is what
        // the remote now has.
        self.receipt(&checkout.tree, tests)?.ok_or_else(|| {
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
        let (code, open) = self.ask(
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
        if code != Some(0) || heads.len() >= MOST || !heads.iter().all(|head| is_id(head)) {
            return Err(format!(
                "no full list of open pull requests: {}",
                open.trim()
            ));
        }
        let receipts = self.listed(&[&format!("{RECEIPTS}/*")])?;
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
        // A receipt covers a tree, and a rebased head can have the same one.
        let trees = if heads.is_empty() {
            String::new()
        } else {
            let mut show = vec!["show", "--no-patch", "--format=%T"];
            show.extend(heads.iter().copied());
            self.git(&show)?
        };
        let is_open = |name: &str| {
            let tree = name.rsplit('/').next();
            trees.lines().any(|open| Some(open) == tree)
        };
        let mut old = Vec::new();
        for (commit, name) in &receipts {
            let date = self.git(&["show", "--no-patch", "--format=%ct", commit])?;
            let date: u64 = date.parse().map_err(|_| format!("no date of {commit}"))?;
            if *commit != keep.commit
                && name.rsplit('/').next() != Some(keep.tree.as_str())
                && date + RECEIPT_KEEP_S < self.host.now()
                && !is_open(name)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::FakeHost;

    #[test]
    fn only_gh_and_calls_of_the_remote_sign_in() {
        let host = FakeHost::default();
        let git = Git::new(&host, Path::new("/"));
        for (program, argument, signs_in) in [
            ("gh", "api", true),
            ("git", "clone", true),
            ("git", "fetch", true),
            ("git", "ls-remote", true),
            ("git", "push", true),
            ("git", "status", false),
            ("git", "checkout", false),
        ] {
            git.ask(program, &[argument]).expect("an answer");
            assert_eq!(host.signs_in.get(), signs_in, "{program} {argument}");
        }
    }

    fn id(digit: char) -> String {
        digit.to_string().repeat(40)
    }

    fn checkout(commit: char, tree: char) -> Checkout {
        Checkout {
            commit: id(commit),
            tree: id(tree),
        }
    }

    #[test]
    fn main_ahead_in_the_same_crate_asks_for_a_merge() {
        let behind = |ahead: &'static str, path: &'static str, now: char| {
            let host = FakeHost::default();
            host.answers(move |line| {
                let text = match line {
                    _ if line.starts_with("git rev-list") => ahead.to_owned(),
                    _ if line.contains(&format!("...{MAIN}")) => path.to_owned(),
                    _ if line.starts_with("git diff") => "crates/larch-cli/b.rs".to_owned(),
                    _ if line.starts_with("git ls-remote") => format!("{}\tmain\n", id(now)),
                    _ => id('1'),
                };
                Some((Some(0), text))
            });
            Git::new(&host, Path::new("/clone"))
                .behind()
                .expect("an answer")
        };
        assert_eq!(behind("0", "", '1'), None);
        assert!(behind("0", "", '2').is_some_and(|said| said.contains("fetch it")));
        let other = behind("3", "crates/larch-core/a.rs", '1').expect("a line");
        assert!(other.ends_with("in other crates"), "{other}");
        let same = behind("3", "crates/larch-cli/a.rs", '2').expect("a line");
        assert!(
            same.contains("Merge main first") && same.contains("more since"),
            "{same}"
        );
    }

    /// A remote that lists commit 1 as the receipt of `tree`, and a commit 1
    /// that has the tree 3.
    fn lists(tree: char) -> FakeHost {
        let host = FakeHost::default();
        host.answers(move |line| {
            let text = if line.starts_with("git ls-remote") {
                format!("{}\t{}\n", id('1'), receipt_of(&id(tree), Tests::All))
            } else {
                id('3')
            };
            Some((Some(0), text))
        });
        host
    }

    #[test]
    fn a_receipt_counts_only_under_its_own_name_and_with_its_tree() {
        let host = lists('3');
        let git = Git::new(&host, Path::new("/clone"));
        assert_eq!(git.receipt(&id('3'), Tests::All), Ok(Some(id('1'))));

        let host = lists('2');
        let git = Git::new(&host, Path::new("/clone"));
        let why = git.receipt(&id('2'), Tests::All).expect_err("another tree");
        assert!(why.contains("with another tree"), "{why}");
        assert_eq!(
            git.receipt(&id('3'), Tests::All),
            Ok(None),
            "another tree's name"
        );
    }

    #[test]
    fn a_receipt_answers_for_its_own_tests_and_fewer_never_for_more() {
        for given in Tests::EACH {
            let host = FakeHost::default();
            host.answers(move |line| {
                let name = receipt_of(&id('3'), given);
                let listed = line.contains("ls-remote") && line.contains(&name);
                let tree = line.contains("rev-parse").then(|| id('3'));
                let text = listed.then(|| format!("{}\t{name}\n", id('1')));
                Some((Some(0), text.or(tree).unwrap_or_default()))
            });
            let git = Git::new(&host, Path::new("/"));
            for wanted in Tests::EACH {
                host.asked.borrow_mut().clear();
                let found = git.receipt(&id('3'), wanted).expect("an answer");
                assert_eq!(found.is_some(), wanted <= given, "{wanted:?} {given:?}");
                let asked = host.asked.borrow();
                let remote = asked.iter().filter(|line| line.contains("ls-remote"));
                assert_eq!(remote.count(), 1, "{asked:?}");
            }
        }
    }

    #[test]
    fn of_two_receipts_the_one_for_the_asked_tests_counts_in_any_order() {
        for order in [['1', '2'], ['2', '1']] {
            let host = FakeHost::default();
            host.answers(move |line| {
                let receipt = |commit| {
                    let tests = if commit == '1' {
                        Tests::Mac
                    } else {
                        Tests::All
                    };
                    format!("{}\t{}\n", id(commit), receipt_of(&id('3'), tests))
                };
                let listed = line.contains("ls-remote");
                let text = if listed {
                    order.map(receipt).concat()
                } else {
                    id('3')
                };
                Some((Some(0), text))
            });
            let git = Git::new(&host, Path::new("/clone"));
            assert_eq!(git.receipt(&id('3'), Tests::Mac), Ok(Some(id('1'))));
            assert_eq!(git.receipt(&id('3'), Tests::All), Ok(Some(id('2'))));
        }
    }

    #[test]
    fn a_branch_whose_name_ends_like_a_receipt_is_none() {
        let host = FakeHost::default();
        host.answers(|line| {
            let branch = format!("refs/heads/{}", receipt_of(&id('3'), Tests::All));
            let listed = format!("{}\t{branch}\n", id('1'));
            line.starts_with("git ls-remote")
                .then_some((Some(0), listed))
        });
        let git = Git::new(&host, Path::new("/clone"));
        assert_eq!(git.receipt(&id('3'), Tests::All), Ok(None));
    }

    #[test]
    fn a_receipt_that_the_remote_does_not_list_is_no_pass() {
        let host = FakeHost::default();
        let git = Git::new(&host, Path::new("/clone"));
        assert!(git.publish(&checkout('1', '2'), Tests::All).is_err());
        assert!(host.was_asked(&format!("{}:{}", id('1'), receipt_of(&id('2'), Tests::All))));

        host.answers(|line| {
            line.starts_with("git push")
                .then(|| (Some(1), "no right to push".to_owned()))
        });
        let why = git
            .publish(&checkout('1', '2'), Tests::All)
            .expect_err("refused");
        assert!(why.contains("no right to push"), "{why}");
    }

    /// Receipts of commits 1 to 5, of which 3 is new, 4 is built on by the open
    /// pull request 9, which has the tree of 5, and the request's own is 2.
    fn receipts(open: &'static str) -> FakeHost {
        let host = FakeHost::default();
        host.clock.set(RECEIPT_KEEP_S * 2);
        host.answers(move |line| {
            let text = match line {
                _ if line.starts_with("gh pr list") => open.to_owned(),
                _ if line.starts_with("git ls-remote") => ['1', '2', '3', '4', '5']
                    .map(|commit| {
                        format!("{}\t{}\n", id(commit), receipt_of(&id(commit), Tests::All))
                    })
                    .concat(),
                _ if line.contains("--format=%T") => id('5'),
                _ if line.starts_with("git show") && line.contains(&id('3')) => {
                    (RECEIPT_KEEP_S + 1).to_string()
                }
                _ if line.starts_with("git show") => "1".to_owned(),
                _ if line.starts_with("git rev-list") && !line.contains(&id('4')) => id('1'),
                _ => String::new(),
            };
            Some((Some(0), text))
        });
        host
    }

    #[test]
    fn only_old_receipts_that_nothing_open_builds_on_are_removed() {
        let host = receipts("9999999999999999999999999999999999999999\n");
        let git = Git::new(&host, Path::new("/clone"));
        assert_eq!(git.prune(&checkout('2', '2')), Ok(1));
        let asked = host.asked.borrow();
        let push = asked.last().expect("a push");
        let name = receipt_of(&id('1'), Tests::All);
        assert_eq!(
            *push,
            format!(
                "git push --quiet --no-verify --force-with-lease={name}:{} origin :{name}",
                id('1')
            )
        );
    }

    #[test]
    fn ssh_asks_nothing_unless_git_has_a_command_of_its_own() {
        let host = FakeHost::default();
        let git = Git::new(&host, Path::new("/clone"));
        let ssh = || {
            let env = host.env.borrow();
            env.iter()
                .find(|(name, _)| name == "GIT_SSH_COMMAND")
                .map(|(_, value)| value.clone())
        };
        git.listed(&["x"]).expect("a list");
        assert_eq!(ssh().as_deref(), Some("ssh -o BatchMode=yes"));
        host.answers(|line| {
            line.ends_with("core.sshCommand")
                .then(|| (Some(0), "ssh -i key\n".to_owned()))
        });
        git.listed(&["x"]).expect("a list");
        assert_eq!(ssh(), None);
    }

    #[test]
    fn no_receipt_is_removed_without_a_full_list_of_open_pull_requests() {
        let host = receipts("HTTP 502");
        let git = Git::new(&host, Path::new("/clone"));
        assert!(git.prune(&checkout('2', '2')).is_err());
        assert!(!host.was_asked("git push"));
    }
}
