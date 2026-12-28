//! `StoredGit::Changes`: heads of pull requests before and after an update, and
//! what `git` answers about them.

use std::{collections::BTreeMap, fmt::Write as _, path::Path};

use crate::git::{GitFixtureError, GitRepository};

type Made<T> = Result<T, GitFixtureError>;
type Files<'a> = &'a [(&'a str, &'a [u8])];

/// Two settings blocks alike but for the names far from the limit.
fn blocks(test: u8, production: u8) -> String {
    let block =
        |name: &str, limit: u8| format!("[{name}]\n#\n#\n#\n#\nlimit = {limit}\n#\n#\n#\n#\n");
    block("test", test) + &block("production", production)
}

/// One pull request and its target, the branches `<name>/topic` and
/// `<name>/main`; each commit a test names is a branch `<name>/<commit>`.
struct Case<'a> {
    repository: &'a GitRepository,
    name: &'static str,
}

impl<'a> Case<'a> {
    /// `main` with `f` and `g`, checked out on `topic`.
    fn new(repository: &'a GitRepository, name: &'static str, f: &str) -> Made<Self> {
        let case = Self { repository, name };
        case.git(&["checkout", "-q", "-f", "--orphan", &case.branch("main")])?;
        case.git(&["rm", "-r", "-f", "-q", "."])?;
        case.commit(&[("f", f.as_bytes()), ("g", b"g\n")])?;
        case.git(&["checkout", "-q", "-b", &case.branch("topic")])?;
        Ok(case)
    }

    fn branch(&self, name: &str) -> String {
        format!("{}/{name}", self.name)
    }

    fn git(&self, arguments: &[&str]) -> Made<String> {
        answer(self.repository, arguments)
    }

    fn head(&self) -> Made<String> {
        self.git(&["rev-parse", "HEAD"])
    }

    fn commit_staged(&self) -> Made<String> {
        self.git(&["commit", "-q", "-m", "work"])?;
        self.head()
    }

    fn commit(&self, files: Files<'_>) -> Made<String> {
        for (name, bytes) in files {
            self.repository.write(name, bytes)?;
        }
        self.git(&["add", "-A"])?;
        self.commit_staged()
    }

    /// Keep `commit` by a name.
    fn keep(&self, name: &str, commit: &str) -> Made<()> {
        let name = format!("refs/heads/{}", self.branch(name));
        self.git(&["update-ref", &name, commit]).map(drop)
    }

    fn commit_as(&self, name: &str, files: Files<'_>) -> Made<String> {
        let commit = self.commit(files)?;
        self.keep(name, &commit)?;
        Ok(commit)
    }

    /// `files` committed on `main`; back on `topic`.
    fn advance(&self, files: Files<'_>) -> Made<()> {
        self.git(&["checkout", "-q", &self.branch("main")])?;
        self.commit(files)?;
        self.git(&["checkout", "-q", &self.branch("topic")])
            .map(drop)
    }

    /// `other` merged cleanly into what is checked out.
    fn merge(&self, other: &str) -> Made<String> {
        self.git(&["merge", "-q", "--no-ff", "--no-edit", other])?;
        self.head()
    }

    fn update_as(&self, name: &str) -> Made<String> {
        let merge = self.merge(&self.branch("main"))?;
        self.keep(name, &merge)?;
        Ok(merge)
    }

    fn rebase(&self) -> Made<String> {
        self.git(&["rebase", "-q", &self.branch("main")])?;
        self.head()
    }

    /// `main` merged into `topic`, which `git` leaves in conflict or is told
    /// not to commit, with `files` as the result.
    fn merge_by_hand(&self, name: &str, files: Files<'_>) -> Made<String> {
        let main = self.branch("main");
        // Fails where there is a conflict; without a merge under way the
        // commit has one parent, which the manifest shows.
        self.repository
            .git(["merge", "-q", "--no-ff", "--no-commit", &main])?;
        self.commit_as(name, files)
    }

    /// `topic` moved to `commit`.
    fn back_to(&self, commit: &str) -> Made<()> {
        self.git(&["checkout", "-q", "-f", "-B", &self.branch("topic"), commit])
            .map(drop)
    }
}

/// `git`'s output, without the line's end.
fn answer(repository: &GitRepository, arguments: &[&str]) -> Made<String> {
    let output = repository.checked(arguments)?;
    Ok(String::from_utf8_lossy(&output.stdout)
        .trim_end()
        .to_owned())
}

pub(super) fn build(repository: &GitRepository) -> Made<()> {
    same_base(repository)?;
    updates(repository)?;
    last_fixes(repository)?;
    past_the_cap(repository)?;
    stacks_and_merged(repository)?;
    let git = |arguments: &[&str]| answer(repository, arguments);
    git(&["checkout", "-q", "-f", "main"])?;
    for topic in git(&["for-each-ref", "--format=%(refname)", "refs/heads/*/topic"])?.lines() {
        git(&["update-ref", "-d", topic])?;
    }
    git(&["pack-refs", "--all"])?;
    // A forge gives any commit by its id.
    git(&["config", "uploadpack.allowAnySHA1InWant", "true"])?;
    for left in ["ORIG_HEAD", "AUTO_MERGE", "REBASE_HEAD"] {
        let left = repository.root().join(".git").join(left);
        if left.exists() {
            std::fs::remove_file(left)?;
        }
    }
    Ok(())
}

fn same_base(repository: &GitRepository) -> Made<()> {
    let case = Case::new(repository, "moved", &blocks(1, 1))?;
    let base = case.head()?;
    let reviewed = case.commit_as("reviewed", &[("f", blocks(9, 1).as_bytes())])?;
    case.back_to(&base)?;
    case.commit_as("head", &[("f", blocks(1, 9).as_bytes())])?;
    let tree = format!("{reviewed}^{{tree}}");
    let again = case.git(&["commit-tree", "-p", &base, "-m", "again", &tree])?;
    case.keep("again", &again)?;

    let case = Case::new(repository, "reordered", "start\nend\n")?;
    let base = case.head()?;
    case.commit_as("reviewed", &[("f", b"start\ncheck()\ndelete()\nend\n")])?;
    case.back_to(&base)?;
    case.commit_as("head", &[("f", b"start\ndelete()\ncheck()\nend\n")])?;

    let case = Case::new(repository, "edited", "f\n")?;
    case.commit_as("reviewed", &[("f", b"pr\n")])?;
    case.commit_as("head", &[("f", b"pr again\n")])?;
    Ok(())
}

fn updates(repository: &GitRepository) -> Made<()> {
    for name in ["merged", "rebased"] {
        let case = Case::new(repository, name, &blocks(1, 1))?;
        case.commit(&[("b.bin", b"\0\x01pr")])?;
        case.git(&["update-index", "--chmod=+x", "f"])?;
        let reviewed = case.commit_staged()?;
        case.git(&["checkout", "-q", "--", "f"])?;
        case.keep("reviewed", &reviewed)?;
        case.advance(&[("g", b"g grew\n")])?;
        if name == "merged" {
            case.update_as("head")?;
        } else {
            case.keep("head", &case.rebase()?)?;
        }
    }

    let case = Case::new(repository, "changed", &blocks(1, 1))?;
    case.commit_as("reviewed", &[("b.bin", b"\0\x01pr")])?;
    case.advance(&[("g", b"g grew\n")])?;
    let updated = case.update_as("updated")?;
    let link = format!("160000,{},sub", "1".repeat(40));
    for (name, change) in [
        ("mode", &["update-index", "--chmod=+x", "f"][..]),
        ("binary", &["add", "b.bin"]),
        ("link", &["update-index", "--add", "--cacheinfo", &link]),
    ] {
        case.back_to(&updated)?;
        repository.write("b.bin", b"\0\x02pr")?;
        case.git(change)?;
        case.keep(name, &case.commit_staged()?)?;
    }

    let case = Case::new(repository, "conflict", &blocks(1, 1))?;
    case.commit_as("reviewed", &[("f", blocks(9, 1).as_bytes())])?;
    case.advance(&[("f", blocks(5, 1).as_bytes())])?;
    case.merge_by_hand("head", &[("f", blocks(9, 1).as_bytes())])?;

    for (name, count) in [("many-300", 300), ("many-301", 301)] {
        let case = Case::new(repository, name, "f\n")?;
        let names: Vec<String> = (1..=count).map(|n| format!("n{n:03}")).collect();
        let files: Vec<(&str, &[u8])> = names
            .iter()
            .map(|name| (name.as_str(), &b"x\n"[..]))
            .collect();
        case.commit_as("reviewed", &files)?;
        case.advance(&[("g", b"g grew\n")])?;
        case.update_as("head")?;
        if count == 301 {
            case.commit_as("more", &[("n301", b"y\n")])?;
        }
    }

    // `main` and `topic` each took the other's commit in.
    let case = Case::new(repository, "ambiguous", "f\n")?;
    let topic = case.commit(&[("f", b"pr\n")])?;
    case.advance(&[("g", b"g grew\n")])?;
    case.update_as("reviewed")?;
    case.commit_as("head", &[("f", b"more\n")])?;
    case.git(&["checkout", "-q", &case.branch("main")])?;
    case.merge(&topic)?;

    let table = "| key | value |\n| --- | --- |\n| a | 1 |\n";
    let ours = format!("{table}| b | 2 |\n");
    let case = Case::new(repository, "rows", "f\n")?;
    case.advance(&[("t.md", table.as_bytes())])?;
    case.rebase()?;
    case.commit_as("reviewed", &[("t.md", ours.as_bytes())])?;
    case.advance(&[("t.md", format!("{table}| c | 3 |\n").as_bytes())])?;
    case.merge_by_hand("head", &[("t.md", format!("{ours}| c | 3 |\n").as_bytes())])?;
    Ok(())
}

fn last_fixes(repository: &GitRepository) -> Made<()> {
    let case = Case::new(repository, "rebased-fix", &blocks(1, 1))?;
    case.commit_as("first", &[("f", blocks(9, 1).as_bytes())])?;
    case.commit_as("kept", &[("h", b"h\n")])?;
    case.advance(&[("g", b"g grew\n")])?;
    case.keep("rebased", &case.rebase()?)?;
    case.keep("below", &case.git(&["rev-parse", "HEAD~1"])?)?;
    case.commit_as("head", &[("h", b"h, repaired\n")])?;

    let case = Case::new(repository, "target-merges", &blocks(1, 1))?;
    case.commit_as("first", &[("f", blocks(9, 1).as_bytes())])?;
    case.commit_as("kept", &[("h", b"h\n")])?;
    case.advance(&[("g", b"g grew\n")])?;
    case.update_as("merge")?;
    case.commit_as("fix", &[("h", b"h, repaired\n")])?;
    case.advance(&[("g", b"g grew more\n")])?;
    let again = case.update_as("again")?;
    let side = case.commit_as("side", &[("i", b"i\n")])?;
    case.back_to(&again)?;
    case.keep("brought", &case.merge(&side)?)?;
    case.advance(&[("g", b"g grew most\n")])?;
    let edited = case.merge_by_hand("edited", &[("h", b"h, repaired in a merge\n")])?;
    case.advance(&[("g", b"g is done\n")])?;
    // The target the first parent.
    case.git(&["checkout", "-q", "--detach", &case.branch("main")])?;
    case.keep("turned", &case.merge(&edited)?)?;

    // The target holds the PR's first commit.
    let case = Case::new(repository, "target-holds", &blocks(1, 1))?;
    let kept = case.commit_as("kept", &[("h", b"h\n")])?;
    case.keep("main", &kept)?;
    case.advance(&[("g", b"g grew\n")])?;
    case.update_as("merge")?;
    case.commit_as("fix", &[("h", b"h, repaired\n")])?;
    case.back_to(&kept)?;
    case.merge_by_hand("edited", &[("h", b"h, repaired in a merge\n")])?;
    Ok(())
}

/// PRs read, then fixed past the cap.
fn past_the_cap(repository: &GitRepository) -> Made<()> {
    let fixed = |name| -> Made<Case<'_>> {
        let case = Case::new(repository, name, &blocks(1, 1))?;
        case.commit_as("read", &[("f", blocks(8, 1).as_bytes())])?;
        case.commit_as("fix", &[("f", blocks(9, 1).as_bytes())])?;
        Ok(case)
    };
    let by_hand = |case: &Case<'_>, name: &str| {
        case.advance(&[("f", blocks(5, 1).as_bytes()), ("g", b"target\n")])?;
        case.merge_by_hand(name, &[("f", blocks(7, 1).as_bytes())])
    };
    let case = fixed("capped-merge")?;
    case.advance(&[("g", b"target\n")])?;
    case.update_as("head")?;

    by_hand(&fixed("capped-by-hand")?, "head")?;

    let case = Case::new(repository, "capped-under-fix", &blocks(1, 1))?;
    case.commit_as("read", &[("f", blocks(8, 1).as_bytes())])?;
    by_hand(&case, "merge")?;
    case.commit_as("fix", &[("h", b"fixed\n")])?;

    let case = fixed("capped-repair")?;
    case.commit_as("repair", &[("f", blocks(6, 1).as_bytes())])?;
    case.commit_as("push", &[("h", b"unread\n")])?;

    let case = fixed("capped-push")?;
    case.commit_as("push", &[("h", b"unread\n")])?;
    case.advance(&[("g", b"target\n")])?;
    case.update_as("merge")?;
    Ok(())
}

fn stacks_and_merged(repository: &GitRepository) -> Made<()> {
    // The upper PR squashed into the lower one, which then took `main` in.
    let case = Case::new(repository, "stack", "f\n")?;
    let lower = case.commit_as("lower", &[("lower", b"lower\n")])?;
    case.commit_as("upper", &[("upper", b"upper\n")])?;
    case.git(&["reset", "-q", "--soft", &lower])?;
    case.git(&["commit", "-q", "-m", "squash"])?;
    case.advance(&[("g", b"g grew\n")])?;
    case.update_as("updated")?;
    case.commit_as("other", &[("upper", b"other\n")])?;

    // Its target holds the PR now.
    let case = Case::new(repository, "merged-pr", "f\n")?;
    case.commit_as("reviewed", &[("f", b"pr\n")])?;
    case.advance(&[("g", b"g grew\n")])?;
    case.keep("base", &case.git(&["rev-parse", &case.branch("main")])?)?;
    let head = case.update_as("head")?;
    case.git(&["checkout", "-q", &case.branch("main")])?;
    case.commit(&[("f", b"pr\n")])?;
    case.merge(&head)?;
    Ok(())
}

/// What `git` answers about each case, a line each:
///
/// - `ref <case>/<name> <commit>`;
/// - `commit <commit> <tree> <parent>...`;
/// - `bases <commit> <commit> <base>...`, the lower id first;
/// - `own <commit> <case> <commit>...`: the commits up to it that the case's
///   `main` lacks, the oldest first;
/// - `merge <commit> <commit of main> <tree>`, or `conflict` and the paths;
/// - `resolved <merge> <path>...`: where a merge differs from what git makes
///   of its parents.
///
/// It leaves objects in the repository, so nothing is stored after it.
pub(super) fn answers(repository: &GitRepository) -> Made<String> {
    let git = |arguments: &[&str]| answer(repository, arguments);
    let mut lines = String::new();
    let mut cases: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let format = "--format=%(refname:lstrip=2) %(objectname)";
    for line in git(&["for-each-ref", format, "refs/heads/*/*"])?.lines() {
        let _ = writeln!(lines, "ref {line}");
        let (name, commit) = line.split_once(' ').unwrap_or_default();
        let (case, _) = name.split_once('/').unwrap_or_default();
        let commits = cases.entry(case.to_owned()).or_default();
        commits.push(commit.to_owned());
    }
    // Cases share commits.
    let mut about = std::collections::BTreeSet::new();
    for (case, named) in &cases {
        let target = format!("{case}/main");
        let listed = |start: &[&str]| -> Made<Vec<String>> {
            let mut arguments = vec!["rev-list", "--topo-order", "--reverse"];
            arguments.extend(start);
            Ok(git(&arguments)?.lines().map(str::to_owned).collect())
        };
        let mut commits = listed(&named.iter().map(String::as_str).collect::<Vec<_>>())?;
        commits.sort();
        for commit in &commits {
            let shown = git(&["log", "-1", "--format=%H %T %P", commit])?;
            about.insert(format!("commit {}", shown.trim_end()));
            let own = listed(&[&format!("{target}..{commit}")])?;
            about.insert(row(&["own", commit, case], &own));
            let shown = git(&["log", "-1", "--format=%P", commit])?;
            if let Some((first, second)) = shown.split_once(' ') {
                let (made, mut paths) = merged(repository, first, second)?;
                let differ = git(&["diff-tree", "-r", "--name-only", &made, commit])?;
                paths.extend(differ.lines().map(str::to_owned));
                paths.sort();
                paths.dedup();
                about.insert(row(&["resolved", commit], &paths));
            }
        }
        for (at, one) in commits.iter().enumerate() {
            for other in &commits[at + 1..] {
                let bases = bases(repository, one, other)?;
                about.insert(row(&["bases", one, other], &bases));
            }
        }
        for held in listed(&[&target])? {
            for commit in commits.iter().filter(|commit| **commit != held) {
                let bases = bases(repository, commit, &held)?;
                if bases.len() != 1 || bases[0] == held {
                    continue;
                }
                let (tree, paths) = merged(repository, commit, &held)?;
                about.insert(if paths.is_empty() {
                    format!("merge {commit} {held} {tree}")
                } else {
                    row(&["merge", commit, &held, "conflict"], &paths)
                });
            }
        }
    }
    for line in about {
        let _ = writeln!(lines, "{line}");
    }
    Ok(lines)
}

fn row(start: &[&str], rest: &[String]) -> String {
    let mut words = start.to_vec();
    words.extend(rest.iter().map(String::as_str));
    words.join(" ")
}

fn bases(repository: &GitRepository, one: &str, other: &str) -> Made<Vec<String>> {
    let bases = answer(repository, &["merge-base", "--all", one, other])?;
    let mut bases: Vec<String> = bases.lines().map(str::to_owned).collect();
    bases.sort();
    Ok(bases)
}

/// The tree `git` makes of two commits, and the paths it leaves in conflict.
fn merged(repository: &GitRepository, one: &str, other: &str) -> Made<(String, Vec<String>)> {
    let command = [
        "merge-tree",
        "--write-tree",
        "--name-only",
        "--no-messages",
        one,
        other,
    ];
    let output = repository.run_at(Path::new(repository.root()), command)?;
    if !output.success() && output.code != Some(1) {
        return Err(GitFixtureError::Git(output));
    }
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    let mut lines = text.lines().map(str::to_owned);
    Ok((lines.next().unwrap_or_default(), lines.collect()))
}
