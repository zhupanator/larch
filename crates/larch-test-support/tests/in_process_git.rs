//! Contracts of `larch_test_support::git`: each form that it carries out in the
//! test's process leaves a repository as the installed `git` does.

use std::{
    ffi::OsStr,
    fmt::Write as _,
    fs,
    io::Write as _,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::OnceLock,
};

use larch_test_support::{
    RunFolder, commit_now, git, git_of_larch, git_try, index_info, listed_tests, merge_conflicts,
    prepared, recorded_merge, sorted_config, wrong_marks,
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
            "rev-parse" | "ls-files" | "ls-remote" | "status" | "diff"
        ) || line.contains("--show")
            || line.contains("get-url")
            || line.starts_with("worktree list")
        {
            self.said
                .push(format!("{line}: {}", self.without_folder(&printed)));
        }
        printed
    }

    /// A command that both sides must refuse.
    /// Compare the text of a file too.
    fn shows(&mut self, file: &str) {
        let text = fs::read_to_string(self.path(file)).expect(file);
        self.said
            .push(format!("{file}: {}", self.without_folder(&text)));
    }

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
        let config = repository.commondir().join("config");
        let config = fs::read_to_string(config).expect("config");
        let config = self.without_folder(&sorted_config(&config));
        let mut state = read("HEAD") + &read("MERGE_HEAD") + &read("MERGE_MSG");
        state += &(read("commondir") + &read("gitdir"));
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
        side.git("repo", "config --local larch.note x#_y");
        side.refuses("repo", "config --local --unset-all larch.many");
        side.git("repo", "config --local --add larch.many one");
        side.git("repo", "config --add larch.many two");
        // An empty value stays when one is added.
        let settings = side.path("repo").join(".git/config");
        let text = fs::read_to_string(&settings).expect("settings");
        fs::write(&settings, format!("{text}[larch]\n\tempty = \n")).expect("settings");
        side.git("repo", "config --add larch.empty two");
        side.git("repo", "config larch.gone one");
        side.git("repo", "config --add larch.gone two");
        side.git("repo", "config --local --unset-all larch.gone");
        // The settings of the repository name the author, and `-c` goes first.
        side.git("repo", "commit -q --allow-empty -m by_someone");
        side.git(
            "repo",
            "-c user.name=T -c user.email=t@t commit -q --allow-empty -m by_t",
        );
    });
}

#[test]
fn add_puts_files_into_the_index() {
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
        side.git("repo", "commit -q -m modes");
        side.git(".", "clone -q @/repo clone");
    });
}

#[test]
fn update_index_marks_entries() {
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
        side.refuses("repo", "checkout -q --orphan main");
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
        side.git("repo", "update-ref refs/heads/by-hand HEAD~1");
        side.git("repo", "update-ref refs/remotes/origin/main HEAD");
        side.git("repo", "update-ref refs/heads/by-hand main main~1");
        side.refuses("repo", "update-ref refs/heads/by-hand main main~1");
        side.git("repo", "update-ref -d refs/heads/low");
        side.refuses("repo", "update-ref refs/heads/tree HEAD^{tree}");
        side.git("repo", "update-ref HEAD main~1");
        side.git(
            "repo",
            "symbolic-ref refs/remotes/origin/HEAD refs/remotes/origin/gone",
        );
        side.git("repo", "update-ref refs/remotes/origin/HEAD main");
        side.git("repo", "symbolic-ref HEAD refs/heads/side");
        side.git(
            "repo",
            "rev-parse v2 v2^{commit} HEAD^{tree} side:side.txt :a.txt",
        );
        side.refuses("repo", "rev-parse -q --verify MERGE_HEAD");
        side.refuses("repo", "rev-parse --verify HEAD HEAD~1");
        side.git(".", "clone -q served.git clone");
        side.git("clone", "branch --set-upstream-to=origin/side main");
        // It is a symbolic ref, and the one that it names moves.
        side.git("clone", "update-ref refs/remotes/origin/HEAD origin/side");
        side.git("clone", "update-ref -d refs/remotes/origin/side");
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
fn a_clean_merge_is_the_one_of_git() {
    let diverge = |side: &mut Side| {
        serve(side);
        side.write("repo/a.txt", "zero\none\ntwo\nthree\nfour\n");
        side.git("repo", "commit -qam on_main");
        side.git("repo", "checkout -q side");
        side.write("repo/a.txt", "one\ntwo\nthree\nfour\nfive\n");
        fs::rename(side.path("repo/dir/b.txt"), side.path("repo/dir/c.txt")).expect("rename");
        side.git("repo", "add -A");
        side.git("repo", "commit -qm on_side");
        side.git("repo", "checkout -q main");
    };
    for line in [
        "merge -q --no-edit side",
        "merge -q side -m a_message",
        "merge -q --no-ff -s ours --no-edit side",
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
        side.git("clone", "merge -q --no-ff --no-edit origin/side");
        side.git("clone", "merge -q --no-edit origin/main");
    });
}

#[test]
fn a_merge_is_ended_by_a_commit_or_a_reset() {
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
        side.git("repo", "reset -q --hard HEAD");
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
            side.refuses(".", "clone -q repo/dir other");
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
        side.git("repo", "remote get-url origin");
        side.git("repo", "remote set-url origin @/moved.git");
        side.git("repo", "remote get-url origin");
        side.git("repo", "remote remove other");
        side.refuses("repo", "remote remove other");
    });
}

#[test]
fn unrelated_histories_are_not_merged() {
    // Neither has a commit of the other.
    same(&["repo"], |side| {
        begin(side);
        side.git("repo", "checkout -q --orphan new");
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
        side.git("repo", "update-ref -d refs/tags/topic");
        side.git("repo", "branch topic");
        side.git("repo", "push -q @/tags.git topic:refs/heads/deep/topic");
        // There a tag has the name, and a branch is pushed.
        side.git("repo", "push -q @/tags.git topic");
        side.git("repo", "push -q @/served.git topic topic:again main:other");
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
        side.git("repo", "tag -a atside -m tag");
        side.git("repo", "push -q @/served.git atside");
        side.git("repo", "commit -q --allow-empty -m of_a_pull_request");
        let id = side.git("repo", "rev-parse HEAD");
        side.git(
            "repo",
            "push -q @/served.git HEAD:refs/pull/5/head HEAD:refs/heads/other",
        );
        side.git("clone", "fetch -q origin +refs/heads/side:refs/heads/low");
        side.refuses(
            "clone",
            "fetch -q origin +refs/heads/missing:refs/heads/low",
        );
        // Only what the branch reaches came.
        side.refuses("clone", &format!("branch probe {id}"));
        side.git("clone", "fetch -q");
        side.git("clone", &format!("branch probe {id}"));
        side.git(
            "clone",
            "config remote.origin.fetch +refs/heads/missing:refs/remotes/origin/missing",
        );
        side.refuses("clone", "fetch -q origin");
        side.refuses("repo", "push -q @/served.git v2:refs/heads/tag");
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
        match merged {
            Ok(_) => assert!(!conflicts),
            Err(error) => assert!(conflicts && error.contains("CONFLICT"), "{error}"),
        }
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
        &["-c", "user.name=x", "config", "user.name", "y"],
        &["fetch", "/x", "+refs/heads/*:refs/heads/*/work"],
        &["fetch", "/x", "+refs/heads/a*:refs/heads/b*"],
        &["fetch", "/x", "+refs/tags/a:refs/tags/b"],
        &["fetch", "/x", "refs/heads/a:refs/heads/b"],
        &["fetch", "/x", "+refs/heads/a:refs/heads/main"],
        &["rev-parse", "-q", "HEAD"],
        &["stash"],
        &[],
    ] {
        refused("", false, arguments);
    }
}

/// A repository with one commit, and a file `new` in it.
fn small() -> RunFolder {
    let folder = RunFolder::new();
    let at = folder.path();
    git(at, &["init", "-q"]);
    git(at, &["commit", "-q", "--allow-empty", "-m", "first"]);
    git(at, &["branch", "side"]);
    git(at, &["tag", "v1"]);
    fs::create_dir(at.join("dir")).expect("folder");
    fs::write(at.join("dir/new"), "new\n").expect("write");
    folder
}

#[test]
#[should_panic(expected = "doesn't carry out a command under attributes")]
fn attributes_are_refused_also_where_no_commit_has_them() {
    let folder = small();
    fs::write(folder.path().join("dir/.gitattributes"), "* text\n").expect("write");
    git(folder.path(), &["add", "dir/new"]);
}

#[test]
#[should_panic(expected = "doesn't carry out a merge over staged changes")]
fn a_merge_over_staged_changes_is_refused() {
    let folder = small();
    let at = folder.path();
    git(at, &["checkout", "-q", "side"]);
    git(at, &["commit", "-q", "--allow-empty", "-m", "side"]);
    git(at, &["checkout", "-q", "main"]);
    git(at, &["add", "dir/new"]);
    git(at, &["merge", "-q", "-s", "ours", "--no-commit", "side"]);
}

/// Forms that depend on the state of the repository.
#[test]
fn a_state_that_would_make_a_difference_is_refused() {
    let refused = |what: &str, prepare: &dyn Fn(&Path), arguments: &[&str]| {
        let folder = small();
        let at = folder.path();
        git(at, &["add", "-A"]);
        git(at, &["commit", "-q", "-m", "dir"]);
        git(at, &["remote", "add", "origin", &at.display().to_string()]);
        prepare(at);
        let panicked = std::panic::catch_unwind(|| git_try(at, arguments));
        let said = *panicked
            .expect_err("a panic")
            .downcast::<String>()
            .expect("text");
        assert!(said.contains(what), "{arguments:?}: {said}");
    };
    let skipped = |at: &Path| {
        git(at, &["update-index", "--skip-worktree", "dir/new"]);
        fs::remove_file(at.join("dir/new")).expect("remove");
    };
    let status = ["status", "--porcelain"];
    refused("a skipped file is missing", &skipped, &status);
    refused("a skipped file is missing", &skipped, &["add", "-u"]);
    refused(
        "a skipped file is missing",
        &skipped,
        &["commit", "-qam", "x"],
    );
    let remove = ["remote", "remove", "origin"];
    let elsewhere = |at: &Path| {
        let spec = "+refs/heads/side:refs/heads/low";
        git(at, &["config", "remote.origin.fetch", spec]);
    };
    refused("fetches elsewhere", &elsewhere, &remove);
    let dotted = |at: &Path| {
        git(at, &["config", "branch.release/v9.0.0.remote", "origin"]);
    };
    refused("a branch with a dot", &dotted, &remove);
    let hidden = |at: &Path| drop(git(at, &["config", "uploadpack.hideRefs", "refs/pull"]));
    refused("uploadpack.hiderefs", &hidden, &["clone", ".", "../hidden"]);
    let alias = ["symbolic-ref", "refs/heads/alias", "refs/heads/main"];
    refused("a branch that is a symbolic ref", &|_| (), &alias);
    let head = ["symbolic-ref", "HEAD", "refs/remotes/origin/main"];
    refused("a HEAD that names no branch", &|_| (), &head);
    let bare = |at: &Path| {
        git(at, &["clone", "-q", "--bare", ".", "bare.git"]);
    };
    refused(
        "names no refs",
        &bare,
        &["-C", "bare.git", "fetch", "-q", "origin"],
    );
}

#[test]
#[should_panic(expected = "doesn't carry out merge of an annotated tag")]
fn a_merge_of_an_annotated_tag_is_refused() {
    let folder = small();
    git(folder.path(), &["tag", "-a", "v2", "-m", "second"]);
    git(folder.path(), &["merge", "-q", "v2"]);
}

#[test]
#[should_panic(expected = "doesn't carry out checkout of a folder from a commit")]
fn a_checkout_of_a_folder_from_a_commit_is_refused() {
    let folder = small();
    git(folder.path(), &["add", "-A"]);
    git(folder.path(), &["commit", "-q", "-m", "dir"]);
    git(folder.path(), &["checkout", "HEAD", "--", "dir"]);
}

#[test]
#[should_panic(expected = "doesn't carry out checkout of a branch of several remotes")]
fn a_branch_of_two_remotes_is_refused() {
    let folder = small();
    let at = folder.path();
    for name in ["origin", "upstream"] {
        git(at, &["remote", "add", name, "/missing"]);
        let there = format!("refs/remotes/{name}/feature");
        git(at, &["update-ref", &there, "HEAD"]);
    }
    git(at, &["checkout", "-q", "feature"]);
}

#[test]
#[should_panic(expected = "doesn't carry out a path that git quotes")]
fn a_rename_to_a_name_that_git_quotes_is_refused() {
    let folder = small();
    let at = folder.path();
    git(at, &["add", "-A"]);
    git(at, &["commit", "-q", "-m", "dir"]);
    fs::rename(at.join("dir/new"), at.join("dir/with space")).expect("rename");
    git(at, &["add", "-A"]);
    git(at, &["status", "--porcelain"]);
}

#[test]
#[should_panic(expected = "doesn't carry out push to a tag that is there")]
fn a_push_moves_no_tag() {
    let (folder, served) = (small(), RunFolder::new());
    let at = folder.path();
    let to = served.path().display().to_string();
    git(served.path(), &["init", "-q", "--bare"]);
    git(at, &["push", "-q", &to, "v1"]);
    git(at, &["commit", "-q", "--allow-empty", "-m", "second"]);
    git(at, &["tag", "-f", "v1"]);
    git(at, &["push", "-q", &to, "v1"]);
}

#[test]
#[should_panic(expected = "under the setting receive.denydeletes=true")]
fn a_push_obeys_or_refuses_the_settings_of_the_other_side() {
    let (folder, served) = (small(), RunFolder::new());
    git(served.path(), &["init", "-q", "--bare"]);
    git(served.path(), &["config", "receive.denyDeletes", "true"]);
    let to = served.path().display().to_string();
    git(folder.path(), &["push", "-q", &to, "main"]);
}

#[test]
fn a_circle_of_symbolic_refs_is_no_ref() {
    let folder = small();
    for (name, to) in [("a", "b"), ("b", "a")] {
        let file = folder.path().join(".git/refs/heads").join(name);
        fs::write(file, format!("ref: refs/heads/{to}\n")).expect("write");
    }
    let moved = git_try(folder.path(), &["update-ref", "refs/heads/a", "HEAD"]);
    assert!(moved.is_err());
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
        // Its objects stay, and no ref names it.
        side.git("served.git", "update-ref -d refs/heads/side");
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
        side.shows("carry.git/FETCH_HEAD");
        let gone = "d".repeat(40);
        side.refuses(
            "carry.git",
            &format!("fetch --no-tags --quiet origin +{gone}:refs/larch/{gone}"),
        );
        side.refuses(
            "carry.git",
            "fetch --no-tags --quiet origin +refs/heads/gone:refs/heads/gone",
        );
        let again = format!("update-ref refs/heads/side {hidden}");
        side.git("served.git", &again);
        side.git(".", "clone -q served.git clone");
        side.git("clone", "remote add target @/repo");
        side.git("clone", "fetch --no-tags --quiet target refs/heads/side");
        side.shows("clone/.git/FETCH_HEAD");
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
        side.write("repo/:(literal)gone", "another");
        side.write("repo/gone", "back");
        side.git("repo", "add -- :(literal):(literal)gone");
        side.git("repo", LINE);
        side.write("repo/skipped", "skipped");
        side.git("repo", "add skipped");
        side.git("repo", "update-index --skip-worktree skipped");
        fs::remove_file(side.path("repo/skipped")).expect("remove");
        side.git("repo", LINE);
    });
}

#[test]
fn a_diff_of_the_index_counts_the_lines_that_git_counts() {
    const LINE: &str = "diff --cached --no-ext-diff --numstat -z -M50%";
    same(&["repo"], |side| {
        begin(side);
        side.write("repo/one", "a\nb\nc\nd\n");
        side.write("repo/with space", "a\nb");
        side.git("repo", "add -A");
        side.git("repo", "commit -q -m files");
        side.git("repo", LINE);
        side.write("repo/one", "a\nB\nc\nd\ne\nf\n");
        side.git("repo", LINE);
        side.write("repo/with space", "a");
        side.git("repo", "add -A");
        side.git("repo", LINE);
    });
}

/// A clone that borrows from another gets only what neither has.
#[test]
fn a_fetch_leaves_out_what_a_lender_has() {
    same(&["bare.git"], |side| {
        serve(side);
        side.git(".", "clone -q @/served.git near");
        side.write("repo/new", "new");
        side.git("repo", "checkout -q main");
        side.git("repo", "add new");
        side.git("repo", "commit -q -m new");
        side.git("repo", "push -q @/served.git main");
        let old = side.git("repo", "rev-parse HEAD~1");
        side.git(".", "init -q --bare bare.git");
        let list = side.path("bare.git").join("objects/info/alternates");
        let lender = side.path("near/.git/objects");
        fs::write(&list, format!("{}\n", lender.display())).expect("alternates");
        side.git("bare.git", "remote add origin @/served.git");
        side.git(
            "bare.git",
            "fetch --no-tags --quiet origin +refs/heads/main:refs/larch/head",
        );
        side.git("bare.git", "rev-parse refs/larch/head");
        fs::remove_file(&list).expect("alternates");
        side.refuses("bare.git", &format!("rev-parse --verify {old}^{{commit}}"));
        fs::write(&list, format!("{}\n", lender.display())).expect("alternates");
    });
}

/// A lender is one repository, named by the whole path of its objects.
#[test]
fn a_fetch_beside_another_lender_is_refused() {
    let near = small();
    let objects = near.path().join(".git/objects").display().to_string();
    for list in [
        "objects\n".to_owned(),
        format!("{objects}\n{objects}\n"),
        format!("{}\n", near.path().display()),
        format!("{}/gone/objects\n", near.path().display()),
        String::new(),
    ] {
        let folder = small();
        let at = folder.path();
        let served = near.path().display().to_string();
        git(at, &["remote", "add", "origin", &served]);
        fs::write(at.join(".git/objects/info/alternates"), &list).expect("alternates");
        let fetch = ["fetch", "-q", "origin", "+refs/heads/side:refs/larch/side"];
        let said = *std::panic::catch_unwind(|| git_try(at, &fetch))
            .expect_err(&list)
            .downcast::<String>()
            .expect("text");
        assert!(said.contains("alternates but"), "{list}: {said}");
    }
}

/// The first id of `FETCH_HEAD` must be all that a merge of it takes.
#[test]
fn a_recorded_merge_of_other_fetched_heads_is_refused() {
    let folder = small();
    let at = folder.path();
    fs::remove_dir_all(at.join("dir")).expect("nothing beside the merge");
    let id = git(at, &["rev-parse", "side"]);
    let merge = ["merge", "--no-ff", "--no-edit", "-m", "m", "FETCH_HEAD"];
    for fetched in [
        format!("{id}\tnot-for-merge\tbranch 'side' of x\n"),
        format!("{id}\t\tbranch 'side' of x\n{id}\t\tbranch 'other' of x\n"),
        format!("{id}\t\tbranch 'side' of x\n{id}\tnot-for-merge\tbranch 'other' of x\n"),
        format!("{id}\n"),
        format!("{id}\t"),
        format!("{id} garbage\t\tbranch 'side' of x\n"),
    ] {
        fs::write(at.join(".git/FETCH_HEAD"), &fetched).expect("fetched");
        let said = *std::panic::catch_unwind(|| recorded_merge("none", at, &merge))
            .expect_err(&fetched)
            .downcast::<String>()
            .expect("text");
        assert!(
            said.contains("a merge of FETCH_HEAD but"),
            "{fetched}: {said}"
        );
    }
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
        });
    }
}

#[test]
fn a_diff_of_the_files_reads_an_index_that_is_gone_or_conflicts() {
    const LINE: &str = "diff --no-ext-diff --name-only";
    same(&[], |side| {
        serve(side);
        side.write("repo/a.txt", "main\n");
        side.git("repo", "commit -qam on_main");
        side.git("repo", "checkout -q side");
        side.write("repo/a.txt", "side\n");
        side.git("repo", "commit -qam on_side");
        assert!(installed(&side.path("repo"), &["merge", "-q", "main"]).is_err());
        side.git("repo", LINE);
        side.write("repo/a.txt", "side\n");
        side.git("repo", LINE);
        fs::remove_file(side.path("repo/.git/index")).expect("index");
        side.git("repo", LINE);
    });
}

/// The attributes of larch's own repository.
#[test]
fn line_ending_attributes_change_nothing_where_no_line_ends_otherwise() {
    const LINE: &str = "diff --no-ext-diff --name-only";
    same(&["repo"], |side| {
        begin(side);
        side.write("repo/.gitattributes", "* text=auto eol=lf\n");
        side.write("repo/one", "one");
        side.git("repo", "add .");
        side.git("repo", "commit -q -m two");
        side.git("repo", LINE);
        side.write("repo/one", "mine");
        side.git("repo", LINE);
        side.git("repo", "commit -q -am three");
        side.git("repo", "reset -q --hard HEAD~1");
        side.git("repo", "status --porcelain");
    });
}

#[test]
#[should_panic(expected = "doesn't carry out a command under attributes")]
fn line_ending_attributes_are_refused_beside_a_carriage_return() {
    let folder = RunFolder::new();
    git(folder.path(), &["init", "-q"]);
    fs::write(folder.path().join(".gitattributes"), "* text=auto eol=lf\n").expect("write");
    fs::write(folder.path().join("one"), "one\r\n").expect("write");
    git(folder.path(), &["add", "."]);
}

/// Where that can't be told, or isn't so, a later command refuses them too.
#[cfg(unix)]
#[test]
fn line_ending_attributes_are_refused_beside_anything_but_plain_files() {
    const LINE: &str = "* text=auto eol=lf\n";
    type Change = fn(&Path);
    let changes: [(&str, Change); 4] = [
        ("a carriage return", |at| {
            fs::write(at.join("one"), "one\r\n").expect("write");
        }),
        ("a link", |at| {
            fs::remove_file(at.join("one")).expect("remove");
            std::os::unix::fs::symlink("two", at.join("one")).expect("link");
        }),
        ("a pipe", |at| {
            fs::remove_file(at.join("one")).expect("remove");
            nix::unistd::mkfifo(&at.join("one"), nix::sys::stat::Mode::S_IRWXU).expect("pipe");
        }),
        ("other attributes in the index", |at| {
            fs::write(at.join(".gitattributes"), "* text\n").expect("write");
            installed(at, &["add", ".gitattributes"]).expect("staged");
            fs::write(at.join(".gitattributes"), LINE).expect("write");
        }),
    ];
    for (what, change) in changes {
        let folder = RunFolder::new();
        let at = folder.path();
        git(at, &["init", "-q"]);
        fs::write(at.join(".gitattributes"), LINE).expect("write");
        fs::write(at.join("one"), "one\n").expect("write");
        git(at, &["add", "."]);
        change(at);
        let said = *std::panic::catch_unwind(|| git(at, &["status", "--porcelain"]))
            .expect_err(what)
            .downcast::<String>()
            .expect("text");
        assert!(
            said.contains("a command under attributes"),
            "{what}: {said}"
        );
    }
}

#[test]
fn a_renamed_remote_takes_its_refs_and_branches_along() {
    same(&["repo"], |side| {
        serve(side);
        side.git("repo", "remote add origin @/served.git");
        side.git("repo", "remote add other @/missing.git");
        side.git("repo", "fetch -q origin");
        side.git("repo", "branch --set-upstream-to origin/main");
        side.refuses("repo", "remote rename origin other");
        side.refuses("repo", "remote rename absent new");
        side.git("repo", "remote rename origin upstream");
        side.git("repo", "remote get-url upstream");
        side.git("repo", "rev-parse upstream/main");
        side.refuses("repo", "rev-parse --verify origin/main");
    });
}

#[test]
fn a_remote_can_have_its_name_back() {
    same(&["repo"], |side| {
        serve(side);
        side.git("repo", "remote add origin @/served.git");
        side.git("repo", "fetch -q origin");
        side.git("repo", "branch --set-upstream-to origin/main");
        side.git("repo", "remote rename origin upstream");
        side.git("repo", "remote rename upstream origin");
        side.git("repo", "fetch -q origin");
    });
}

/// `arguments` panics in a repository after `steps`, and changes no setting.
fn not_carried_out(steps: &[&[&str]], arguments: &[&str]) {
    let folder = RunFolder::new();
    let at = folder.path();
    git(at, &["init", "-q", "-b", "main"]);
    for step in steps {
        git(at, step);
    }
    let settings = || fs::read_to_string(at.join(".git/config")).expect("settings");
    let before = settings();
    let refused = std::panic::catch_unwind(|| git_try(at, arguments)).expect_err("a refusal");
    let said = refused.downcast_ref::<String>().expect("a text");
    assert!(said.contains("doesn't carry out"), "{said}");
    assert_eq!(settings(), before);
}

#[test]
fn what_libgit2_does_otherwise_with_a_remote_is_refused() {
    let origin: &[&str] = &["remote", "add", "origin", "/one.git"];
    let beside: &[&str] = &["remote", "add", "origin.backup", "/two.git"];
    // What is left of it is no remote for libgit2.
    let without_address: &[&str] = &["config", "--unset-all", "remote.origin.backup.url"];
    let around: &[&str] = &["remote", "add", "backup.remote.origin", "/two.git"];
    let twice: &[&str] = &[
        "config",
        "--add",
        "remote.origin.fetch",
        "+refs/heads/*:refs/remotes/origin/*",
    ];
    let again: &[&str] = &["config", "--add", "remote.origin.url", "/one.git"];
    let pushed: &[&str] = &["config", "--add", "remote.origin.pushurl", "/one.git"];
    let odd: &[&str] = &["remote", "add", "origin", "/one\\two.git"];
    let second: &[&str] = &["config", "--add", "remote.origin.url", "/two.git"];
    let elsewhere: &[&str] = &[
        "config",
        "remote.origin.fetch",
        "+refs/heads/*:refs/other/*",
    ];
    for change in [
        &["remote", "rename", "origin", "upstream"][..],
        &["remote", "remove", "origin"],
    ] {
        not_carried_out(&[origin, beside], change);
        not_carried_out(&[origin, elsewhere], change);
        not_carried_out(&[origin, beside, without_address], change);
        not_carried_out(&[origin, around], change);
        not_carried_out(&[origin, twice], change);
        not_carried_out(&[origin, again], change);
        not_carried_out(&[origin, pushed, pushed], change);
    }
    not_carried_out(&[odd], &["remote", "rename", "origin", "upstream"]);
    for use_of in [
        &["fetch", "-q", "origin"][..],
        &["push", "-q", "origin", "main"],
        &["remote", "get-url", "origin"],
    ] {
        not_carried_out(&[origin, second], use_of);
    }
    for value in ["", " a", "a\"b", "a\\b", "a#b"] {
        not_carried_out(&[], &["config", "--add", "larch.note", value]);
    }
}

#[test]
fn a_detached_worktree_is_added_listed_and_removed() {
    same(&["repo", "one/work", "two/work"], |side| {
        begin(side);
        side.git("repo", "tag first HEAD^");
        side.git("repo", "worktree list --porcelain");
        for at in ["two", "one", "gone", "removed"] {
            side.git("repo", &format!("worktree add --detach @/{at}/work first"));
        }
        side.refuses("repo", "worktree add --detach @/one/work first");
        side.refuses("repo", "worktree add --detach @/none/work no-such-commit");
        side.git("repo", "worktree remove --force @/removed/work");
        assert!(!side.path("removed/work").exists());
        side.refuses("repo", "worktree remove --force @/removed/work");
        side.refuses("repo", "worktree remove --force @/repo");
        fs::remove_dir_all(side.path("gone/work")).expect("gone");
        side.git("repo", "worktree list --porcelain");
        side.refuses("repo", "worktree add --detach @/gone/work first");
        assert!(!side.path("gone/work").exists());
        // Another folder where the worktree was is nobody's to delete.
        side.write("gone/work/other.txt", "other\n");
        side.refuses("repo", "worktree remove --force @/gone/work");
        let kept = fs::read_to_string(side.path("gone/work/other.txt"));
        assert_eq!(kept.expect("the other folder's file"), "other\n");
        fs::remove_dir_all(side.path("gone/work")).expect("another folder");
        side.write("repo/.git/worktrees/work/locked", "");
        side.refuses("repo", "worktree remove --force @/two/work");
        fs::remove_file(side.path("repo/.git/worktrees/work/locked")).expect("unlocked");
        // Its HEAD, index and files are its own.
        side.git("one/work", "checkout -q --detach main");
        side.write("two/work/a.txt", "changed\n");
        side.git("two/work", "add a.txt");
        side.git("two/work", "commit -q -m in_the_worktree");
        side.git("repo", "rev-parse HEAD");
        side.git("two/work", "worktree list --porcelain");
        side.git("repo", "worktree remove --force @/gone/work");
        side.git("repo", "worktree list --porcelain");
    });
}

#[test]
fn the_last_worktree_leaves_nothing() {
    same(&["repo"], |side| {
        begin(side);
        side.git("repo", "worktree add --detach @/work HEAD");
        side.git("repo", "worktree remove --force @/work");
        assert!(!side.path("repo/.git/worktrees").exists());
    });
}

#[test]
fn index_info_sets_entries_that_have_no_file() {
    let id = "0123456789012345678901234567890123456789";
    let mut lines: Vec<Vec<u8>> = [
        format!("160000 {id} 0\tmodule"),
        format!("100644 {id} 1\tdir/b.txt"),
        format!("100755 {id} 2\tdir/b.txt"),
        format!("100644 {id} 3\tdir/b.txt"),
        format!("0 {} 0\ta.txt", "0".repeat(40)),
        format!("100644 {id} 0\t"),
    ]
    .map(String::into_bytes)
    .into();
    // macOS refuses such a file name; the index takes it.
    lines[5].extend(b"\xff.txt");
    let lines: Vec<&[u8]> = lines.iter().map(Vec::as_slice).collect();
    let staged =
        |repository: &Path| installed(repository, &["ls-files", "--stage"]).expect("ls-files");
    let [ours, theirs] = [(), ()].map(|()| {
        let folder = RunFolder::new();
        let at = folder.path();
        git(at, &["init", "-q"]);
        fs::create_dir(at.join("dir")).expect("folder");
        for name in ["a.txt", "dir/b.txt"] {
            fs::write(at.join(name), "text\n").expect(name);
        }
        git(at, &["add", "-A"]);
        folder
    });
    index_info(ours.path(), &lines);
    let mut command = Command::new("git") // lint-subprocess-via-runner: ok the installed git is what the contract compares with
        .args(["update-index", "--index-info"])
        .current_dir(theirs.path())
        .stdin(Stdio::piped())
        .spawn()
        .expect("the installed git");
    let mut input = command.stdin.take().expect("input");
    input.write_all(&lines.join(&b'\n')).expect("lines");
    input.write_all(b"\n").expect("the last line's end");
    drop(input);
    assert!(command.wait().expect("the installed git").success());
    assert_eq!(staged(ours.path()), staged(theirs.path()));
}

#[test]
fn index_info_takes_only_whole_ids_and_plain_paths() {
    let id = "0123456789012345678901234567890123456789";
    for line in [
        "100644 01234567 0\ta.txt".to_owned(),
        format!("100644 {id} 01\ta.txt"),
        format!("100644 {id} +1\ta.txt"),
        format!("100644 {id} 4\ta.txt"),
        format!("100644 {} 0\ta.txt", "0".repeat(40)),
        format!("0 {id} 0\ta.txt"),
        format!("100644 {id} 0\tconflict.txt"),
        format!("0 {} 0\tconflict.txt", "0".repeat(40)),
        format!("100644 {id} 0\t\"a.txt\""),
        format!("100644 {id} 0\ta.txt\n100644 {id} 0\tb.txt"),
    ] {
        let folder = RunFolder::new();
        git(folder.path(), &["init", "-q"]);
        let conflict = [1, 2].map(|stage| format!("100644 {id} {stage}\tconflict.txt"));
        index_info(
            folder.path(),
            &[conflict[0].as_bytes(), conflict[1].as_bytes()],
        );
        let refused = std::panic::catch_unwind(|| index_info(folder.path(), &[line.as_bytes()]));
        assert!(refused.is_err(), "{line}");
    }
}

#[test]
#[should_panic(expected = "doesn't carry out a command under attributes")]
fn a_worktree_of_a_commit_with_attributes_is_refused() {
    let folder = RunFolder::new();
    let root = folder.path().join("repo");
    fs::create_dir(&root).expect("folder");
    git(&root, &["init", "-q", "-b", "main"]);
    git(&root, &["commit", "-q", "--allow-empty", "-m", "none"]);
    let commit = {
        let repository = git2::Repository::open(&root).expect("repository");
        let blob = repository.blob(b"* text\n").expect("blob");
        let mut tree = repository.treebuilder(None).expect("tree");
        tree.insert(".gitattributes", blob, 0o100_644)
            .expect("entry");
        let tree = repository
            .find_tree(tree.write().expect("tree"))
            .expect("tree");
        let who = git2::Signature::now("T", "t@example.invalid").expect("name");
        repository
            .commit(
                Some("refs/heads/other"),
                &who,
                &who,
                "attributes",
                &tree,
                &[],
            )
            .expect("commit")
            .to_string()
    };
    git(&root, &["worktree", "add", "--detach", "../work", &commit]);
}

#[test]
fn a_commit_of_now_differs_from_others_in_its_date_alone() {
    let folder = RunFolder::new();
    let root = folder.path();
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["commit", "-q", "--allow-empty", "-m", "old"]);
    fs::write(root.join("file"), "text\n").expect("file");
    git(root, &["add", "file"]);
    let now = || git2::Signature::now("T", "t@example.invalid").expect("name");
    let before = now().when().seconds();
    commit_now(root, "new");
    let after = now().when().seconds();
    let repository = git2::Repository::open(root).expect("repository");
    let new = repository
        .head()
        .expect("head")
        .peel_to_commit()
        .expect("commit");
    let old = new.parent(0).expect("parent");
    assert!((before..=after).contains(&new.time().seconds()));
    assert_eq!(new.author().when(), new.committer().when());
    assert_eq!(new.message().ok(), Some("new\n"));
    assert_eq!(new.committer().email().ok(), old.committer().email().ok());
    assert!(new.tree().expect("tree").get_name("file").is_some());
    assert_eq!(git(root, &["status", "--porcelain"]), "");
    let read = installed(root, &["log", "-1", "--format=%ct %at %s"]).expect("git reads it");
    let time = new.time().seconds();
    assert_eq!(read.trim(), format!("{time} {time} new"));
}

/// `docs/validate.md`, "Which tests run where".
#[test]
fn each_marked_test_is_one_of_this_executable() {
    let wrong = wrong_marks("larch-test-support/in_process_git", &listed_tests(&[]));
    assert_eq!(wrong, [""; 0], "test-sets.tsv: ignored, or no test");
}
