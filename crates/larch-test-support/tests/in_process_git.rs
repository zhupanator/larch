//! Contracts of `larch_test_support::git`: each form that it carries out in the
//! test's process leaves a repository as the installed `git` does.

use std::{
    ffi::OsStr,
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::OnceLock,
};

use larch_test_support::{
    RunFolder, git, git_of_larch, git_try, merge_conflicts, prepared, sorted_config,
};

/// A file with the settings that the one in process has without being told.
fn settings() -> &'static Path {
    static FILE: OnceLock<PathBuf> = OnceLock::new();
    FILE.get_or_init(|| {
        let file = RunFolder::new().path().join("gitconfig");
        let text = "[user]\n\tname = Larch Fixture\n\temail = fixture@example.invalid\n\
                    [init]\n\tdefaultBranch = main\n[maintenance]\n\tauto = false\n\
                    # Which branches a title leaves out differs between versions.\n\
                    [merge]\n\tsuppressDest = main\n\tsuppressDest = master\n\
                    # Newer versions of git set the remote's HEAD in a fetch.\n\
                    [remote \"origin\"]\n\tfollowRemoteHEAD = never\n";
        fs::write(&file, text).expect("settings");
        file
    })
}

/// The installed `git` with the identity and the date of the one in process,
/// and with no other settings. `Err` is what it said when it failed.
fn installed(directory: &Path, arguments: &[&str]) -> Result<String, String> {
    let output = Command::new("git") // lint-subprocess-via-runner: ok the installed git is what the contract compares with
        .args(arguments)
        .current_dir(directory)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", directory)
        .env("LC_ALL", "C")
        .env("GIT_CONFIG_GLOBAL", settings())
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_DATE", "2001-02-03T04:05:06Z")
        .env("GIT_COMMITTER_DATE", "2001-02-03T04:05:06Z")
        .output()
        .expect("the installed git");
    let text = |bytes: &[u8]| {
        String::from_utf8_lossy(bytes)
            .trim_end_matches('\n')
            .to_owned()
    };
    if output.status.success() {
        Ok(text(&output.stdout))
    } else {
        Err(text(&output.stdout) + "\n" + &text(&output.stderr))
    }
}

/// One side of a comparison: a folder, and who carries out its commands.
struct Side {
    name: &'static str,
    folder: PathBuf,
    run: fn(&Path, &[&str]) -> Result<String, String>,
    /// What each command gave, for the comparison.
    said: Vec<String>,
}

impl Side {
    fn path(&self, name: &str) -> PathBuf {
        self.folder.join(name)
    }

    /// `git <line>` in the folder `at`; the words of `line` are its arguments,
    /// `_` in one stands for a space and `@` for the folder of the side.
    fn runs(&self, at: &str, line: &str) -> Result<String, String> {
        let here = self.folder.display().to_string();
        let words: Vec<String> = line
            .split(' ')
            .map(|word| {
                word.strip_prefix("@/")
                    .map_or_else(|| word.replace('_', " "), |rest| format!("{here}/{rest}"))
            })
            .collect();
        let words: Vec<&str> = words.iter().map(String::as_str).collect();
        (self.run)(&self.path(at), &words)
    }

    /// A command that must work, and print the same on both sides.
    fn git(&mut self, at: &str, line: &str) -> String {
        let printed = self
            .runs(at, line)
            .unwrap_or_else(|error| panic!("git {line} in {at}: {error}"));
        // What `git` tells a person isn't carried over.
        let verb = line
            .split(' ')
            .find(|word| !word.starts_with('-') && !word.contains('='))
            .unwrap_or_default();
        if matches!(
            verb,
            "rev-parse"
                | "rev-list"
                | "log"
                | "ls-files"
                | "ls-remote"
                | "show"
                | "status"
                | "symbolic-ref"
                | "diff"
        ) || line.starts_with("config")
            || line.contains("--show-current")
        {
            self.said
                .push(format!("{line}: {}", self.without_folder(&printed)));
        }
        printed
    }

    /// A command that both sides must refuse.
    fn refuses(&self, at: &str, line: &str) {
        assert!(self.runs(at, line).is_err(), "git {line} in {at} works");
    }

    fn write(&self, name: &str, text: &str) {
        let path = self.path(name);
        fs::create_dir_all(path.parent().expect("a parent")).expect("folder");
        fs::write(path, text).expect(name);
    }

    fn without_folder(&self, text: &str) -> String {
        let folder = &self.folder;
        let real = folder.canonicalize().expect("the folder");
        text.replace(&real.display().to_string(), "<folder>")
            .replace(&folder.display().to_string(), "<folder>")
    }

    /// The repository `at`: its own files as they are, and what the installed
    /// `git` says of it. It starts few programs, since ids are equal only where
    /// the objects are.
    fn state(&self, at: &str) -> String {
        let directory = self.path(at);
        let repository = git2::Repository::open(&directory).expect(at);
        let read = |name: &str| {
            let text = fs::read_to_string(repository.path().join(name)).unwrap_or_default();
            format!("## {name}\n{}\n", self.without_folder(&text))
        };
        let config = fs::read_to_string(repository.path().join("config")).expect("config");
        let config = self.without_folder(&sorted_config(&config));
        let mut state = read("HEAD") + &read("MERGE_HEAD") + &read("MERGE_MSG");
        state += &read("MERGE_MODE");
        state += &read("ORIG_HEAD");
        let _ = writeln!(state, "## config\n{config}## refs");
        let mut refs: Vec<String> = repository
            .references()
            .expect("refs")
            .map(|found| {
                let found = found.expect("a ref");
                let name = found.name().expect("a name");
                let to = found.symbolic_target().expect("a target");
                to.map_or_else(
                    || format!("{name} {}\n", found.target().expect("an id")),
                    |to| format!("{name} -> {to}\n"),
                )
            })
            .collect();
        refs.sort();
        state += &refs.concat();
        state += "## log of HEAD\n";
        for entry in repository.reflog("HEAD").expect("log").iter() {
            let message = entry.message().expect("message").unwrap_or_default();
            let line = format!("{} {} {message}\n", entry.id_old(), entry.id_new());
            state += &self.without_folder(&line);
        }
        let mut commands = vec![&["fsck", "--strict", "--no-dangling"][..]];
        if !repository.is_bare() {
            state += "## index\n";
            for entry in repository.index().expect("index").iter() {
                let path = String::from_utf8_lossy(&entry.path).into_owned();
                let flags = (entry.flags & 0xf000, entry.flags_extended);
                let _ = writeln!(state, "{:o} {} {flags:x?} {path}", entry.mode, entry.id);
            }
            // Before `status`, which would write the dates of unchanged files.
            commands.push(&["diff-files", "--name-status"]);
            commands.push(&["status", "--porcelain=v2", "--branch", "--ignored"]);
        }
        for arguments in commands {
            let printed = installed(&directory, arguments)
                .unwrap_or_else(|error| format!("it failed: {error}"));
            let printed = self.without_folder(&printed);
            let _ = writeln!(state, "## {}\n{printed}", arguments.join(" "));
        }
        if !repository.is_bare() {
            state += "## files\n";
            files(&directory, Path::new(""), &mut state);
        }
        state
    }
}

/// Each file with its mode and text, without those of the repository.
fn files(top: &Path, at: &Path, state: &mut String) {
    let mut names: Vec<_> = fs::read_dir(top.join(at))
        .expect("folder")
        .map(|entry| entry.expect("entry").file_name())
        .filter(|name| name != OsStr::new(".git"))
        .collect();
    names.sort();
    for name in names {
        let path = at.join(name);
        let full = top.join(&path);
        let found = full.symlink_metadata().expect("metadata");
        if found.is_dir() {
            let _ = writeln!(state, "{}/", path.display());
            files(top, &path, state);
        } else if found.is_symlink() {
            let target = fs::read_link(&full).expect("symlink");
            let _ = writeln!(state, "{} -> {}", path.display(), target.display());
        } else {
            #[cfg(unix)]
            let mode = std::os::unix::fs::PermissionsExt::mode(&found.permissions()) & 0o777;
            #[cfg(not(unix))]
            let mode = 0;
            let text = fs::read(&full).expect("file");
            let _ = writeln!(state, "{} {mode:o} {}", path.display(), text.escape_ascii());
        }
    }
}

/// Run `steps` with the one in process and with the installed `git`, and compare
/// what they printed and the repositories they left.
fn same(repositories: &[&str], steps: impl Fn(&mut Side)) {
    let run = |name, run: fn(&Path, &[&str]) -> Result<String, String>| {
        let mut side = Side {
            name,
            folder: RunFolder::new().path().to_owned(),
            run,
            said: Vec::new(),
        };
        steps(&mut side);
        side
    };
    let (ours, theirs) = (run("in process", git_of_larch), run("installed", installed));
    assert_eq!(ours.said, theirs.said, "what the commands printed");
    for repository in repositories {
        let (one, other) = (ours.state(repository), theirs.state(repository));
        if one != other {
            let differs: Vec<String> = one
                .lines()
                .filter(|line| !other.lines().any(|there| there == *line))
                .map(|line| format!("in process: {line}"))
                .chain(
                    other
                        .lines()
                        .filter(|line| !one.lines().any(|here| here == *line))
                        .map(|line| format!("installed:  {line}")),
                )
                .collect();
            panic!("{repository} differs:\n{}\n\n{one}", differs.join("\n"));
        }
    }
}

/// Give `side` a copy of what `steps` leave, which it runs once in the process.
fn from_prepared(side: &mut Side, what: &str, steps: impl Fn(&mut Side)) {
    let (name, run) = (side.name, side.run);
    let (folder, ()) = prepared(&format!("{what} {name}"), |at| {
        steps(&mut Side {
            name,
            folder: at.to_owned(),
            run,
            said: Vec::new(),
        });
    });
    folder.path().clone_into(&mut side.folder);
}

/// `repo` with two commits on `main`.
fn begin(side: &mut Side) {
    from_prepared(side, "begin", commits);
}

fn commits(side: &mut Side) {
    fs::create_dir(side.path("repo")).expect("repo");
    side.git("repo", "init -q");
    side.write("repo/a.txt", "one\ntwo\nthree\n");
    side.write("repo/dir/b.txt", "b\n");
    side.git("repo", "add -A");
    side.git("repo", "commit -q -m first");
    side.write("repo/a.txt", "one\ntwo\nthree\nfour\n");
    side.git("repo", "commit -qam second_change");
}

/// [`begin`], and `served.git` with the branches `main` and `side`.
fn serve(side: &mut Side) {
    from_prepared(side, "serve", |side| {
        commits(side);
        side.git("repo", "checkout -q -b side");
        side.write("repo/side.txt", "side\n");
        side.git("repo", "add .");
        side.git("repo", "commit -q -m side");
        side.git("repo", "checkout -q main");
        side.git("repo", "tag v1");
        side.git("repo", "tag -a v2 -m second_tag");
        side.git(".", "clone -q --bare @/repo served.git");
    });
}

#[test]
fn init_makes_the_repository_that_git_makes() {
    same(&["a", "b", "c.git", "d/e", "f"], |side| {
        fs::create_dir(side.path("a")).expect("a");
        side.git("a", "init --quiet");
        side.git(".", "init -q -b trunk b");
        side.git(".", "init --bare --initial-branch=other c.git");
        side.git(".", "init --quiet --initial-branch main d/e");
        side.git(".", "-c init.defaultBranch=trunk init f");
    });
}

#[test]
fn config_reads_and_writes_the_repositorys_settings() {
    same(&["repo"], |side| {
        begin(side);
        side.git("repo", "config user.name Someone_Else");
        side.git("repo", "config user.email someone@example.invalid");
        side.git("repo", "config uploadpack.allowAnySHA1InWant true");
        side.git("repo", "config branch.main.note x#_y");
        side.git("repo", "config user.name");
        side.git("repo", "config --unset branch.main.note");
        side.refuses("repo", "config branch.main.note");
        // The settings of the repository name the author, and `-c` goes first.
        side.git("repo", "commit -q --allow-empty -m by_someone");
        side.git(
            "repo",
            "-c user.name=T -c user.email=t@t commit -q --allow-empty -m by_t",
        );
    });
}

#[test]
fn add_rm_and_mv_change_the_index_and_the_files() {
    same(&["repo"], |side| {
        begin(side);
        side.write("repo/.gitignore", "*.log\nout/\n");
        side.write("repo/x.log", "ignored\n");
        side.write("repo/y.log", "forced\n");
        side.write("repo/new/one.txt", "1\n");
        side.write("repo/new/two.txt", "2\n");
        side.write("repo/later.txt", "untracked\n");
        side.refuses("repo", "add x.log");
        side.refuses("repo", "add missing.txt");
        side.git("repo", "add -f y.log");
        side.git("repo", "add .gitignore new/one.txt");
        side.git("repo/new", "add -- two.txt");
        side.git("repo", "status --porcelain");
        side.git("repo", "commit -q -m files");
        fs::remove_file(side.path("repo/new/one.txt")).expect("remove");
        side.git("repo", "add new/one.txt");
        side.git("repo", "rm -q dir/b.txt");
        side.git("repo", "rm -q --cached -- *.log");
        side.git("repo", "mv a.txt new/c.txt");
        side.git("repo", "mv new/two.txt three.txt");
        side.refuses("repo", "rm -q missing.txt");
        side.write("repo/three.txt", "changed\n");
        side.git("repo", "mv three.txt four.txt");
        side.git("repo", "ls-files");
    });
    same(&["repo"], |side| {
        begin(side);
        fs::remove_file(side.path("repo/dir/b.txt")).expect("remove");
        side.write("repo/a.txt", "other\n");
        side.write("repo/n.txt", "new\n");
        side.git("repo", "add --all");
        side.git("repo", "ls-files --stage");
        side.git("repo", "commit --quiet -m all");
    });
}

#[cfg(unix)]
#[test]
fn modes_symlinks_and_odd_names_are_kept() {
    use std::os::unix::fs::{PermissionsExt as _, symlink};
    same(&["repo", "clone"], |side| {
        begin(side);
        side.write("repo/run.sh", "#!/bin/sh\n");
        fs::set_permissions(side.path("repo/run.sh"), fs::Permissions::from_mode(0o755))
            .expect("mode");
        symlink("a.txt", side.path("repo/link")).expect("link");
        side.write("repo/with space [x].txt", "odd\n");
        side.write("repo/crlf.txt", "one\r\ntwo\r\n");
        side.git("repo", "add -A");
        side.git("repo", "update-index --chmod=+x a.txt");
        side.git("repo", "commit -q -m modes");
        side.git(".", "clone -q @/repo clone");
    });
}

#[test]
fn update_index_and_read_tree_change_entries_alone() {
    same(&["repo"], |side| {
        begin(side);
        side.git("repo", "update-index --skip-worktree a.txt");
        side.git("repo", "update-index --assume-unchanged dir/b.txt");
        side.write("repo/a.txt", "hidden\n");
        side.git("repo", "status --porcelain");
        side.refuses("repo", "update-index --skip-worktree missing");
    });
    same(&["repo"], |side| {
        begin(side);
        for (on, off) in [
            ("--skip-worktree", "--no-skip-worktree"),
            ("--assume-unchanged", "--no-assume-unchanged"),
        ] {
            side.git("repo", &format!("update-index {on} a.txt"));
            side.git("repo", &format!("update-index {off} a.txt"));
        }
    });
    same(&["repo"], |side| {
        begin(side);
        side.git("repo", "read-tree HEAD~1");
        side.git("repo", "status --porcelain");
        side.git("repo", "read-tree --empty");
        side.git("repo", "ls-files");
        side.git("repo", "add a.txt");
    });
}

#[test]
fn commit_writes_the_commits_of_git() {
    same(&["repo"], |side| {
        begin(side);
        side.refuses("repo", "commit -q -m nothing");
        side.git("repo", "commit -q --allow-empty -m empty -m with_a_body");
        side.write("repo/a.txt", "amended\n");
        side.git("repo", "add a.txt");
        side.git("repo", "commit -q --amend -m amended");
        side.write("repo/a.txt", "again\n");
        side.git("repo", "commit -q -a --amend --no-edit");
        side.write("repo/a.txt", "one\ntwo\nthree\nfour\n");
        side.git("repo", "add a.txt");
        side.refuses("repo", "commit -q --amend --no-edit");
        side.write("repo/a.txt", "again\n");
        side.git("repo", "add a.txt");
        side.git("repo", "log -1 --format=%B");
        side.git("repo", "log --format=%s HEAD");
        side.git("repo", "rev-list --parents -n1 HEAD");
        side.git("repo", "rev-list HEAD~1..HEAD");
        side.git("repo", "rev-list --count HEAD");
        side.git("repo", "show HEAD:a.txt");
    });
}

#[test]
fn checkout_moves_head_and_the_files() {
    same(&["repo"], |side| {
        begin(side);
        side.git("repo", "checkout -q -b topic");
        side.write("repo/t.txt", "t\n");
        side.git("repo", "add -A");
        side.git("repo", "commit -q -m topic");
        side.git("repo", "checkout -q main");
        side.git("repo", "checkout -q -");
        side.git("repo", "checkout -q -b other HEAD~1");
        side.git("repo", "checkout --quiet -B other main");
        side.git("repo", "checkout -q -B topic");
        side.git("repo", "branch --show-current");
        side.refuses("repo", "checkout -q -b main");
        side.refuses("repo", "checkout -q missing");
        side.write("repo/a.txt", "changed\n");
        side.refuses("repo", "checkout -q main~1");
        side.git("repo", "checkout -q -- a.txt");
        side.write("repo/dir/b.txt", "kept over the switch\n");
        side.git("repo", "checkout -q main~1");
        side.git("repo", "rev-parse --abbrev-ref HEAD");
    });
    same(&["repo"], |side| {
        begin(side);
        side.git("repo", "checkout -q --detach");
        side.git("repo", "commit -q --allow-empty -m detached");
        side.git("repo", "checkout -q main");
        side.git("repo", "checkout -q --detach main");
        side.git("repo", "checkout main~1 -- a.txt");
    });
    same(&["repo"], |side| {
        begin(side);
        side.git("repo", "checkout -q --orphan new");
        side.git("repo", "commit -q -m root");
    });
}

#[test]
fn branches_tags_and_refs_are_those_of_git() {
    same(&["repo", "clone"], |side| {
        serve(side);
        side.git("repo", "branch low main~1");
        side.git("repo", "branch -f low main");
        side.refuses("repo", "branch low");
        side.refuses("repo", "branch -f main low");
        side.git("repo", "branch gone");
        side.git("repo", "branch -D gone");
        side.git("repo", "tag -am message v3 main~1");
        side.refuses("repo", "tag v1");
        side.git("repo", "tag -d v1");
        side.git("repo", "update-ref refs/heads/by-hand HEAD~1");
        side.git("repo", "update-ref refs/remotes/origin/main HEAD");
        side.git("repo", "update-ref refs/heads/by-hand main main~1");
        side.refuses("repo", "update-ref refs/heads/by-hand main main~1");
        side.git("repo", "update-ref -d refs/heads/low");
        side.git(
            "repo",
            "symbolic-ref refs/remotes/origin/HEAD refs/remotes/origin/gone",
        );
        side.git("repo", "update-ref refs/remotes/origin/HEAD main~1");
        side.git("repo", "symbolic-ref HEAD");
        side.git("repo", "symbolic-ref --short HEAD");
        side.git(
            "repo",
            "rev-parse v2 v2^{commit} HEAD^{tree} side:side.txt :a.txt",
        );
        side.refuses("repo", "rev-parse -q --verify MERGE_HEAD");
        side.refuses("repo", "rev-parse --verify HEAD HEAD~1");
        side.git(".", "clone -q served.git clone");
        side.git("clone", "branch --set-upstream-to=origin/side main");
        side.git("clone", "update-ref -d refs/remotes/origin/main");
    });
}

#[test]
fn reset_moves_the_branch_and_what_it_is_asked_to() {
    for kind in ["--soft", "--mixed", "--hard"] {
        same(&["repo"], |side| {
            begin(side);
            side.write("repo/dir/b.txt", "changed\n");
            side.write("repo/n.txt", "new\n");
            side.git("repo", "add n.txt");
            side.git("repo", &format!("reset -q {kind} HEAD~1"));
        });
    }
}

#[test]
fn stash_puts_changes_aside() {
    same(&["repo"], |side| {
        begin(side);
        side.write("repo/a.txt", "changed\n");
        side.write("repo/dir/b.txt", "staged\n");
        side.git("repo", "add dir/b.txt");
        side.git("repo", "stash -q");
        side.git(
            "repo",
            "rev-parse stash@{0}^{tree} stash@{0}^2^{tree} stash@{0}^1",
        );
        side.git("repo", "log -1 --format=%B stash@{0}");
        side.git("repo", "log -1 --format=%B stash@{0}^2");
        side.git("repo", "stash -q");
        side.write("repo/a.txt", "again\n");
        side.write("repo/untracked.txt", "new\n");
        side.git("repo", "stash push -q -u");
        side.git("repo", "rev-parse stash@{0} stash@{1} stash@{0}^3");
    });
}

#[test]
fn a_clean_merge_is_the_one_of_git() {
    let diverge = |side: &mut Side| {
        serve(side);
        side.write("repo/a.txt", "zero\none\ntwo\nthree\nfour\n");
        side.git("repo", "commit -qam on_main");
        side.git("repo", "checkout -q side");
        side.write("repo/a.txt", "one\ntwo\nthree\nfour\nfive\n");
        side.git("repo", "mv dir/b.txt dir/c.txt");
        side.git("repo", "commit -qam on_side");
        side.git("repo", "checkout -q main");
    };
    for line in [
        "merge -q --no-edit side",
        "merge -q side -m a_message",
        "merge -q --no-edit v2",
        "merge -q --no-ff -s ours --no-edit side",
        "merge -q --no-ff -X ours --no-edit side",
        "merge -q --no-commit side",
        "merge -q --no-commit --no-ff side",
    ] {
        same(&["repo"], |side| {
            diverge(side);
            side.git("repo", line);
        });
    }
    // The titles name the branch that is merged into, and a commit by its id.
    same(&["repo", "clone"], |side| {
        diverge(side);
        let main = side.git("repo", "rev-parse main");
        side.git("repo", "checkout -q side");
        side.git("repo", &format!("merge -q --no-edit {main}"));
        side.git(".", "clone -q repo clone");
        side.git("clone", "checkout -q --detach origin/main");
        side.refuses("clone", "merge -q --ff-only origin/side~1");
        side.git("clone", "merge -q --no-ff --no-edit origin/side");
        side.git("clone", "merge -q --no-edit origin/main");
    });
}

#[test]
fn a_merge_is_ended_by_a_commit_or_an_abort() {
    let start = |side: &mut Side| {
        serve(side);
        side.write("repo/dir/b.txt", "main\n");
        side.git("repo", "commit -qam on_main");
        side.git("repo", "merge -q --no-commit side");
    };
    same(&["repo"], |side| {
        start(side);
        // How a test resolves a conflict without one: it writes the files.
        side.write("repo/a.txt", "resolved\n");
        side.git("repo", "add a.txt");
        side.git("repo", "commit -q --no-edit");
        side.git("repo", "rev-parse HEAD^1 HEAD^2");
    });
    same(&["repo"], |side| {
        start(side);
        side.refuses("repo", "merge -q --no-edit v1");
        side.git("repo", "merge --abort");
        side.refuses("repo", "merge --abort");
    });
    same(&["repo"], |side| {
        serve(side);
        side.git("repo", "merge -q side");
        side.git("repo", "merge -q --no-ff --no-edit main");
        side.git("repo", "checkout -q -b more main~1");
        side.git("repo", "merge -q --no-ff --no-edit main");
    });
}

#[test]
fn a_clone_has_the_refs_settings_and_files_of_git() {
    same(
        &["repo", "served.git", "clone", "bare", "sub/files", "side"],
        |side| {
            serve(side);
            side.git(".", "clone -q @/served.git clone");
            side.git("clone", "checkout -q side");
            side.git("clone", "checkout -q -b mine origin/side");
            side.git(".", "clone -q --no-checkout served.git bare");
            fs::create_dir(side.path("sub")).expect("sub");
            fs::create_dir(side.path("sub/files")).expect("files");
            side.git("sub/files", "clone -q @/repo .");
            side.git(".", "clone -q -b side served.git side");
            side.refuses(".", "clone -q served.git clone");
            side.refuses(".", "clone -q missing other");
        },
    );
    same(&["empty"], |side| {
        side.git(".", "init -q --bare none.git");
        side.git(".", "clone -q none.git empty");
    });
}

#[test]
fn push_and_fetch_move_the_refs_that_git_moves() {
    same(&["repo", "served.git", "clone", "other.git"], |side| {
        serve(side);
        side.git(".", "clone -q served.git clone");
        side.git(".", "init -q --bare other.git");
        side.git("clone", "checkout -q -b 5-topic");
        side.git("clone", "commit -q --allow-empty -m topic");
        side.git("clone", "push --quiet origin HEAD");
        side.git("clone", "push -q -u origin 5-topic:refs/heads/6-topic");
        let head = side.git("clone", "rev-parse HEAD");
        side.git(
            "clone",
            &format!("push -q ../other.git {head}:refs/heads/by-id main"),
        );
        side.git("clone", "push -q ../other.git v1 :by-id");
        side.git("repo", "commit -q --allow-empty -m moved");
        side.git("repo", "push -q @/served.git main side");
        side.git("repo", "remote add origin @/served.git");
        side.git("repo", "commit -q --amend --allow-empty -m rewritten");
        side.refuses("repo", "push -q origin main");
        side.git("repo", "push -q -f origin main");
        side.refuses("repo", "push -q origin missing");
        side.refuses("repo", "push -q ../missing.git main");
        side.git("clone", "fetch -q");
        side.git(
            "clone",
            "fetch --quiet --no-tags origin +refs/heads/side:refs/heads/low",
        );
    });
}

#[test]
fn remote_changes_the_settings() {
    same(&["repo"], |side| {
        serve(side);
        side.git("repo", "remote add origin @/served.git");
        side.git("repo", "remote add other @/missing.git");
        side.refuses("repo", "remote add other @/served.git");
        side.git("repo", "fetch -q origin");
        side.git("repo", "remote set-url origin @/moved.git");
        side.git("repo", "remote remove other");
        side.refuses("repo", "remote remove other");
    });
}

/// What `git` refuses is refused, and changes nothing.
#[test]
fn work_that_git_protects_is_kept() {
    same(&["repo"], |side| {
        begin(side);
        side.write("repo/a.txt", "changed\n");
        side.write("repo/dir/b.txt", "staged\n");
        side.git("repo", "add dir/b.txt");
        for line in [
            "rm -q a.txt",
            "rm -q dir/b.txt",
            "rm -q dir/b.txt a.txt",
            "rm -q dir",
            "rm -q -r dir",
        ] {
            side.refuses("repo", line);
        }
        side.git("repo", "rm -q --cached a.txt");
        side.write("repo/dir/b.txt", "changed again\n");
        side.refuses("repo", "rm -q --cached dir/b.txt");
        side.git("repo", "rm -q -f dir/b.txt");
    });
    // Neither has a commit of the other.
    same(&["repo"], |side| {
        begin(side);
        side.git("repo", "checkout -q --orphan new");
        side.git("repo", "rm -q -r -f .");
        side.write("repo/other.txt", "other\n");
        side.git("repo", "add -A");
        side.git("repo", "commit -q -m root");
        side.refuses("repo", "merge -q --no-edit main");
    });
}

#[test]
fn the_ours_strategy_never_fast_forwards() {
    for line in [
        "merge -q -s ours --no-commit side",
        "merge -q -s ours --no-edit side",
    ] {
        same(&["repo"], |side| {
            serve(side);
            side.git("repo", line);
        });
    }
}

#[test]
fn history_is_in_the_order_of_git() {
    same(&["repo"], |side| {
        serve(side);
        for name in ["one", "two", "three"] {
            side.git("repo", &format!("commit -q --allow-empty -m main_{name}"));
            side.git("repo", "checkout -q side");
            side.git("repo", &format!("commit -q --allow-empty -m side_{name}"));
            side.git("repo", "checkout -q main");
            side.git("repo", "merge -q --no-edit side");
        }
        side.git("repo", "commit -q --allow-empty -m last");
        for names in [
            "main",
            "side main",
            "main side",
            "v1..main",
            "main ^side",
            "main~2 side~1",
        ] {
            side.git("repo", &format!("rev-list --parents {names}"));
            side.git("repo", &format!("rev-list --count {names}"));
            side.git("repo", &format!("log -n4 --format=%s {names}"));
        }
    });
}

/// `git` clones a repository on the same machine with all its objects.
#[test]
fn a_clone_has_the_objects_that_no_ref_reaches() {
    let mut lost = Vec::new();
    for run in [git_try, installed] {
        let mut side = Side {
            name: if lost.is_empty() {
                "in process"
            } else {
                "installed"
            },
            folder: PathBuf::new(),
            run,
            said: Vec::new(),
        };
        begin(&mut side);
        side.git("repo", "commit -q --allow-empty -m lost");
        let id = side.git("repo", "rev-parse HEAD");
        side.git("repo", "reset -q --hard HEAD~1");
        side.git(".", "clone -q repo clone");
        side.git("clone", &format!("branch found {id}"));
        lost.push(id);
    }
    assert_eq!(lost[0], lost[1]);
}

#[test]
fn a_push_goes_to_the_ref_that_git_chooses() {
    same(&["served.git"], |side| {
        serve(side);
        side.git(".", "init -q --bare tags.git");
        side.git("repo", "tag topic main~1");
        side.git("repo", "push -q @/tags.git topic");
        side.git("repo", "tag -d topic");
        side.git("repo", "branch topic");
        // There a tag has the name, and a branch is pushed.
        side.git("repo", "push -q @/tags.git topic");
        side.git(
            "repo",
            "push -q @/served.git topic v1 topic:again main:other",
        );
        side.refuses("repo", "push -q @/served.git :missing");
        side.git("tags.git", "rev-parse refs/heads/topic refs/tags/topic");
    });
}

#[test]
fn a_fetch_also_moves_the_branch_that_the_settings_follow() {
    same(&["clone"], |side| {
        serve(side);
        side.git(".", "clone -q served.git clone");
        side.git("repo", "checkout -q side");
        side.git("repo", "commit -q --allow-empty -m moved");
        side.git("repo", "push -q @/served.git side");
        side.git("clone", "fetch -q origin +refs/heads/side:refs/heads/low");
    });
}

#[test]
fn a_conflict_is_found_where_git_finds_it() {
    let mut side = Side {
        name: "in process",
        folder: PathBuf::new(),
        run: git_try,
        said: Vec::new(),
    };
    serve(&mut side);
    side.write("repo/a.txt", "main\n");
    side.git("repo", "commit -qam on_main");
    for (text, conflicts) in [("side\n", true), ("main\n", false)] {
        side.git("repo", "checkout -q side");
        side.write("repo/a.txt", text);
        side.git("repo", "commit -qam on_side");
        side.git("repo", "checkout -q main");
        let repo = side.path("repo");
        assert_eq!(merge_conflicts(&repo, "main", "side"), conflicts);
        let merged = installed(&repo, &["merge-tree", "--write-tree", "main", "side"]);
        let merged = merged.unwrap_or_else(|error| error);
        assert_eq!(merged.contains("CONFLICT"), conflicts, "{merged}");
    }
}

#[test]
#[should_panic(expected = "doesn't carry out a merge with conflicts")]
fn a_conflict_needs_the_real_git() {
    let folder = RunFolder::new();
    let at = folder.path();
    let commit = |text: &str| {
        fs::write(at.join("a"), text).expect("write");
        git(at, &["add", "a"]);
        git(at, &["commit", "-q", "-m", text]);
    };
    git(at, &["init", "-q"]);
    commit("base\n");
    git(at, &["checkout", "-q", "-b", "side"]);
    commit("side\n");
    git(at, &["checkout", "-q", "main"]);
    commit("main\n");
    git(at, &["merge", "-q", "side"]);
}

#[test]
fn what_would_differ_from_git_is_refused_loudly() {
    let refused = |settings: &str, hook: bool, arguments: &[&str]| {
        let folder = RunFolder::new();
        let at = folder.path().to_owned();
        git(&at, &["init", "-q"]);
        let config = fs::read_to_string(at.join(".git/config")).expect("config");
        fs::write(at.join(".git/config"), config + settings).expect("config");
        if hook {
            fs::create_dir(at.join(".git/hooks")).expect("hooks");
            fs::write(at.join(".git/hooks/pre-commit"), "").expect("hook");
        }
        let panicked = std::panic::catch_unwind(|| git_try(&at, arguments));
        assert!(panicked.is_err(), "{settings} {arguments:?}");
    };
    let commit = ["commit", "-q", "--allow-empty", "-m", "x"];
    refused("", true, &commit);
    refused("[core]\n\thooksPath = /hooks\n", false, &commit);
    refused("[commit]\n\tgpgsign = true\n", false, &commit);
    refused("[filter \"x\"]\n\tclean = cat\n", false, &["add", "-A"]);
    refused(
        "[tag]\n\tgpgSign = true\n",
        false,
        &["tag", "-a", "x", "-m", "x"],
    );
    refused(
        "[core]\n\tautocrlf = true\n",
        false,
        &["status", "--porcelain"],
    );
    refused(
        "[url \"/x\"]\n\tinsteadOf = /y\n",
        false,
        &["fetch", "/y", "+refs/a:refs/b"],
    );
    refused(
        "[remote \"origin\"]\n\turl = /x\n\tpushurl = /y\n",
        false,
        &["push", "origin", "main"],
    );
    refused("[remote \"origin\"]\n\turl = ../x\n", false, &["fetch"]);
    for arguments in [
        &["gc"][..],
        &["commit", "--gpg-sign", "-m", "x"],
        &["-c", "core.autocrlf=true", "add", "-A"],
        &["clone", "https://example.invalid/x.git", "x"],
        &["init", "-q"],
        &["add", "-q", "a"],
        &["add", "-u", "a"],
        &["reset", "-q", "--", "a"],
        &["update-index", "a"],
        &["fetch", "/x", "refs/heads/a:refs/heads/b"],
        &["fetch", "/x", "+refs/heads/a:refs/heads/main"],
        &["rev-list", "-q", "HEAD"],
        &["rev-parse", "--show-toplevel", "HEAD"],
        &[],
    ] {
        refused("", false, arguments);
    }
}

#[test]
#[should_panic(expected = "doesn't carry out a command under attributes")]
fn attributes_are_refused() {
    let folder = RunFolder::new();
    git(folder.path(), &["init", "-q"]);
    fs::write(folder.path().join(".gitattributes"), "* text\n").expect("write");
    git(folder.path(), &["add", "-A"]);
}

/// A served repository and a clone with one changed and one staged file.
fn setup(at: &Path) -> String {
    git(at, &["init", "-q", "repo"]);
    let repo = at.join("repo");
    fs::write(repo.join("a.txt"), "a\n").expect("write");
    fs::write(repo.join("b.txt"), "b\n").expect("write");
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "first"]);
    let served = at.join("served.git").display().to_string();
    git(at, &["clone", "-q", "--bare", "repo", &served]);
    git(at, &["clone", "-q", &served, "clone"]);
    let clone = at.join("clone");
    fs::write(clone.join("b.txt"), "changed\n").expect("write");
    fs::write(clone.join("c.txt"), "staged\n").expect("write");
    git(&clone, &["add", "c.txt"]);
    git(&clone, &["rev-parse", "HEAD"])
}

#[test]
fn a_copy_of_a_prepared_setup_is_like_the_one_built() {
    let built = RunFolder::new();
    let head = setup(built.path());
    let copy = |expected: bool| {
        let mut ran = false;
        let copied = prepared("clone", |at| {
            ran = true;
            setup(at)
        });
        assert_eq!(ran, expected, "it is built once");
        copied
    };
    // Two calls of one line share a setup; the second changes nothing for a third.
    let mut copies = Vec::new();
    for expected in [true, false, false] {
        let (folder, id) = copy(expected);
        assert_eq!(id, head);
        copies.push(folder);
        if expected {
            let clone = copies[0].path().join("clone");
            git(&clone, &["commit", "-q", "-m", "only here"]);
            git(&clone, &["push", "-q", "origin", "HEAD"]);
        }
    }
    let state = |folder: &RunFolder| {
        let side = Side {
            name: "in process",
            folder: folder.path().to_owned(),
            run: git_try,
            said: Vec::new(),
        };
        ["repo", "served.git", "clone"].map(|name| side.state(name))
    };
    let expected = state(&built);
    assert!(expected[2].contains("M\tb.txt"), "{}", expected[2]);
    assert!(
        expected[2].contains("url = <folder>/served.git"),
        "{}",
        expected[2]
    );
    for folder in copies.into_iter().skip(1) {
        let pack = folder.path().join("served.git/objects");
        let loose = fs::read_dir(pack)
            .expect("objects")
            .filter(|entry| entry.as_ref().expect("entry").file_name().len() == 2);
        assert_eq!(loose.count(), 0, "all objects are packed");
        assert_eq!(state(&folder), expected);
    }
}

#[test]
#[should_panic(expected = "names the folder of the setup")]
fn a_setup_whose_files_name_its_folder_is_refused() {
    let _ = prepared("named", |at| {
        fs::write(at.join("note"), at.display().to_string()).expect("write");
    });
}

/// The forms that larch itself sends, as `RecordedGit` hands them on.
#[test]
fn larchs_bare_clone_and_its_fetches_are_those_of_git() {
    same(&["carry.git", "clone"], |side| {
        serve(side);
        side.git("served.git", "config uploadpack.allowAnySHA1InWant true");
        let hidden = side.git("repo", "rev-parse side");
        side.git("served.git", "update-ref refs/pull/5/head side~1");
        side.git(".", "init --bare carry.git");
        for setting in [
            "core.hooksPath /dev/null",
            "rerere.enabled false",
            "commit.gpgsign false",
            "user.name larch",
            "user.email implement-epic@larch.invalid",
        ] {
            side.git("carry.git", &format!("config --local {setting}"));
        }
        side.git("carry.git", "remote add origin @/served.git");
        for spec in [
            "+refs/pull/5/head:refs/larch/head",
            "+refs/heads/main:refs/larch/target",
        ] {
            side.git(
                "carry.git",
                &format!("fetch --no-tags --quiet origin {spec}"),
            );
        }
        let by_id = format!("fetch --no-tags --quiet origin +{hidden}:refs/larch/{hidden}");
        side.git("carry.git", &by_id);
        let gone = "d".repeat(40);
        side.refuses(
            "carry.git",
            &format!("fetch --no-tags --quiet origin +{gone}:refs/larch/{gone}"),
        );
        side.refuses(
            "carry.git",
            "fetch --no-tags --quiet origin +refs/heads/gone:refs/heads/gone",
        );
        side.git(".", "clone -q served.git clone");
        side.git("clone", "remote add target @/repo");
        side.git("clone", "fetch --no-tags --quiet target refs/heads/side");
        let fetched = fs::read_to_string(side.path("clone/.git/FETCH_HEAD")).expect("fetched");
        side.said.push(side.without_folder(&fetched));
        side.git("clone", "ls-remote origin refs/tags/*");
        side.git("clone", "ls-remote origin refs/none/*");
        side.git("clone", "branch --set-upstream-to origin/side main");
        side.git("clone", "checkout --no-track -b feature origin/side");
    });
}

#[test]
fn a_clone_that_borrows_objects_reads_them_as_with_git() {
    same(&["replay", "s1-1", "s1-2"], |side| {
        serve(side);
        let commit = side.git("repo", "rev-parse side");
        side.git(".", "clone --shared --no-checkout @/repo replay");
        side.git("replay", &format!("checkout --detach {commit}"));
        side.git("replay", "merge --no-ff --no-edit -m Replay origin/main~1");
        side.git(".", "clone @/served.git s1-1");
        side.git(
            ".",
            "clone --reference-if-able s1-1 --dissociate @/served.git s1-2",
        );
        for (clone, borrows) in [("replay", true), ("s1-2", false)] {
            let list = side.path(clone).join(".git/objects/info/alternates");
            assert_eq!(list.exists(), borrows, "{clone} of {}", side.name);
        }
    });
}

#[test]
fn a_diff_of_the_files_names_those_that_git_names() {
    use std::os::unix::fs::PermissionsExt as _;
    const LINE: &str = "diff --no-ext-diff --name-only";
    same(&["repo"], |side| {
        begin(side);
        for name in ["gone", "hidden", "mode", "same", "touched", "with space"] {
            side.write(&format!("repo/{name}"), name);
        }
        side.git("repo", "add -A");
        side.git("repo", "commit -q -m files");
        side.git("repo", LINE);
        side.write("repo/a.txt", "changed\r\n");
        side.write("repo/with space", "changed");
        side.write("repo/new", "untracked");
        side.write("repo/staged", "staged");
        side.git("repo", "add staged");
        side.write("repo/hidden", "hidden, but changed");
        side.git("repo", "update-index --assume-unchanged hidden");
        // The same bytes at another time are no change.
        side.write("repo/touched", "touched");
        fs::remove_file(side.path("repo/gone")).expect("remove");
        fs::set_permissions(side.path("repo/mode"), fs::Permissions::from_mode(0o755))
            .expect("mode");
        side.git("repo", LINE);
        side.git("repo", "update-index --skip-worktree a.txt");
        side.git("repo", LINE);
        side.git("repo", "add -- :(literal)with_space");
        side.git("repo", LINE);
    });
}

#[test]
fn files_written_over_a_conflict_end_it() {
    for add in ["add -A", "add -- :(literal)a.txt", "add a.txt"] {
        same(&["repo"], |side| {
            serve(side);
            side.write("repo/a.txt", "main\n");
            side.git("repo", "commit -qam on_main");
            side.git("repo", "checkout -q side");
            side.write("repo/a.txt", "side\n");
            side.git("repo", "commit -qam on_side");
            // The engine makes no conflict alone, so the installed one does here.
            let merge = ["merge", "-q", "main"];
            assert!(installed(&side.path("repo"), &merge).is_err());
            side.write("repo/a.txt", "resolved\n");
            side.git("repo", add);
            side.git("repo", "ls-files --stage");
            side.git("repo", "commit --no-edit");
            side.git("repo", "log -1 --format=%B");
        });
    }
}
